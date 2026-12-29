//! A bot's motion: how it moves in each of its states.
//!
//! Posture is a set of damped springs that each state retargets, never restarts; gestures are short
//! authored one-shots on top (a blink, a glance, the celebration). Everything random is seeded per
//! bot, so bots never move in step and the same bot always moves the same way. Nothing here reads a
//! clock: whoever draws it steps it by the time that passed, so frames can be rendered exactly.
//!
//! It has two [`Manner`]s: calm in lists, where many bots sit at the edge of your eye all day, and
//! lively up close. A calm face someone points at turns lively until they leave.
//! It decides nothing about the bot: which state it's in is the box's (`bots.now.state`), and
//! offline the client's own (its computer can't be reached).
//!
//! Units: the body's radius is 1; y grows downwards; angles are radians.

use std::f32::consts::{PI, TAU};

pub mod acts;

/// What a bot is doing, as it's drawn: the box's state, or offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Idle,
    Working,
    Thinking,
    NeedsYou,
    Blocked,
    Done,
    Offline,
    Asleep,
}

impl State {
    pub const ALL: &'static [State] = &[
        State::Idle,
        State::Working,
        State::Thinking,
        State::NeedsYou,
        State::Blocked,
        State::Done,
        State::Offline,
        State::Asleep,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Working => "working",
            State::Thinking => "thinking",
            State::NeedsYou => "needs-you",
            State::Blocked => "blocked",
            State::Done => "done",
            State::Offline => "offline",
            State::Asleep => "asleep",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            State::Idle => "Idle",
            State::Working => "Working",
            State::Thinking => "Thinking",
            State::NeedsYou => "Needs you",
            State::Blocked => "Blocked",
            State::Done => "Done",
            State::Offline => "Offline",
            State::Asleep => "Asleep",
        }
    }
}

/// How much a bot moves, by how large it's drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Manner {
    /// In lists: at rest unless it has something to say.
    Calm,
    /// Up close: every state in full.
    Lively,
}

impl Manner {
    /// A face this large or larger, in points, is one you're looking at.
    pub const UP_CLOSE: f32 = 48.;

    pub fn at(size: f32) -> Self {
        if size >= Self::UP_CLOSE { Manner::Lively } else { Manner::Calm }
    }
}

/// The state symbols share the body as one of their dots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    None,
    Dots,
    Alert,
}

/// The winding up, three turns of the eyes and recovery of a lively finish.
pub const CELEBRATION: f32 = 0.14 + COAST_END + BRAKE + 0.55;
/// Up close, how long a bot with nothing to do sways on after something last went on around it, and
/// how long it takes to come to a stand. From then on it only blinks and glances, so a face that's
/// there all day (a pinned one) doesn't have its window drawn all day.
const SWAYS_FOR: f32 = 10.;
const STANDS_IN: f32 = 3.;
/// From the start of the winding up: when the turn starts to brake, and how long it brakes.
const COAST_END: f32 = 0.99;
const BRAKE: f32 = 0.9;
/// A calm finish: one hop, one turn of the eyes.
pub const CALM_FINISH: f32 = 0.95;
/// A blocked bot's "!" shakes this long: every [`ALERT_PERIOD`] when lively, once when calm.
pub const SHAKE: f32 = 0.9;
pub const ALERT_PERIOD: f32 = 2.2;
pub const DOT_PERIOD: f32 = 1.4;

/// A bot's temperament, from the face it was given (its saved `face`): the same states, moved a
/// little differently, so a bot keeps its character.
#[derive(Clone, Copy, Debug)]
pub struct Temperament {
    pub blink_every: f32,
    pub glance_every: f32,
    pub rest_open: f32,
    pub rest_squint: f32,
    pub rest_scale: f32,
    pub look_up: f32,
    /// How often, of its blinks, one eye blinks alone.
    pub one_eye: f32,
}

impl Temperament {
    pub fn of(face: &str) -> Self {
        let calm = Temperament { blink_every: 1.0, glance_every: 1.0, rest_open: 1.0, rest_squint: 0.06, rest_scale: 1.0, look_up: 0.05, one_eye: 0.15 };
        match face {
            "happy" => Temperament { rest_squint: 0.26, ..calm },
            "sleepy" => Temperament { rest_open: 0.72, blink_every: 1.35, glance_every: 1.4, ..calm },
            "wink" => Temperament { one_eye: 0.45, ..calm },
            "curious" => Temperament { glance_every: 0.65, look_up: 0.11, rest_scale: 1.04, ..calm },
            "bright" => Temperament { rest_scale: 1.06, rest_open: 1.05, blink_every: 0.85, ..calm },
            _ => calm,
        }
    }
}

/// A damped spring: `v += (-2ζω·v - ω²·(x - target))·dt`, stepped at most 1/240 s at a time.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
    pub w: f32,
    pub z: f32,
}

impl Spring {
    pub fn new(x: f32, w: f32, z: f32) -> Self {
        Spring { x, v: 0., target: x, w, z }
    }

    pub(super) fn step(&mut self, dt: f32) {
        let steps = (dt * 240.).ceil().max(1.) as usize;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = -2. * self.z * self.w * self.v - self.w * self.w * (self.x - self.target);
            self.v += a * h;
            self.x += self.v * h;
        }
    }

    /// At rest, to within `eps` (and moving slower than one `eps` a frame).
    pub(super) fn settled(&self, eps: f32) -> bool {
        (self.x - self.target).abs() < eps && self.v.abs() * (1. / 60.) < eps
    }

    pub(super) fn snap(&mut self) {
        self.x = self.target;
        self.v = 0.;
    }
}

/// SplitMix64: a small, well-mixed generator, seeded per bot.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x6A09_E667_F3BC_C909)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }
}

/// A bot's seed, from its id: per bot, so its copies on screen agree and no two bots agree.
pub fn seed_of(id: &str) -> u64 {
    id.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01B3))
}

/// What to draw this frame.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub x: f32,
    pub y: f32,
    /// The lean, about the bottom of the body.
    pub lean: f32,
    /// A turn about the body's centre (the celebration's flip).
    pub spin: f32,
    /// Squash and stretch: under 1 squashes towards the floor.
    pub sy: f32,
    /// How wide it is: none, as much wider as it is lower.
    pub sx: Option<f32>,
    /// Blend from the shape's own gaze to the state's gaze.
    pub focused: f32,
    pub gaze_angle: f32,
    pub gx: f32,
    pub gy: f32,
    /// How open each eye is (1 open, 0 shut), the lids and blinks together.
    pub open: [f32; 2],
    /// The lower lids raised (a smile in the eyes).
    pub squint: f32,
    /// The upper lids slanted: over 0 the outer corners drop (worried), under 0 the inner (intent).
    pub slant: f32,
    /// How wide and tall each eye is, how far its inner corner is turned down, and how much lower it
    /// is than the other.
    pub wide: [f32; 2],
    pub tall: [f32; 2],
    pub tilt: [f32; 2],
    pub down: [f32; 2],
    /// The shape shut eyes make: over 0 a ∪ (asleep), under 0 a ∩ (happy).
    pub curve: f32,
    pub scale: f32,
    /// Angle about the vertical axis in radians.
    pub turn: f32,
    /// Colour (1) to grey (0).
    pub color: f32,
    pub alpha: f32,
    pub glyph: Glyph,
    /// How far into the symbol the body is (0 face, 1 symbol).
    pub glyph_amt: f32,
    /// The symbol's own clock (seconds).
    pub glyph_t: f32,
    pub alert_t: f32,
    /// Mix between the two symbols, so neither has to disappear first.
    pub dots: f32,
    pub still: bool,
    /// Done's sparks, how far along (0 none).
    pub burst: f32,
    /// How far big gestures reach at this size (1 at 64 points and up): small copies stay in
    /// their place.
    pub reach: f32,
    /// How far over its slot's edge it may go, in parts of the slot: past that it's drawn smaller.
    pub room: f32,
}

impl Pose {
    pub fn rest() -> Self {
        Pose {
            x: 0.,
            y: 0.,
            lean: 0.,
            spin: 0.,
            sy: 1.,
            sx: None,
            focused: 0.,
            gaze_angle: 0.,
            gx: 0.,
            gy: -0.05,
            open: [1., 1.],
            squint: 0.06,
            slant: 0.,
            wide: [1.; 2],
            tall: [1.; 2],
            tilt: [0.; 2],
            down: [0.; 2],
            curve: 0.,
            scale: 1.,
            turn: 0.,
            color: 1.,
            alpha: 1.,
            glyph: Glyph::None,
            glyph_amt: 0.,
            glyph_t: 0.,
            alert_t: 0.,
            dots: 0.,
            still: false,
            burst: 0.,
            reach: 1.,
            room: 0.,
        }
    }

    /// This, so much (0 to 1) of the way to `to`.
    pub fn toward(&self, to: &Pose, k: f32) -> Pose {
        let mix = |a: f32, b: f32| a + (b - a) * k;
        let eyes = |a: [f32; 2], b: [f32; 2]| [mix(a[0], b[0]), mix(a[1], b[1])];
        // (A symbol only one of them shows is that one's.)
        let shows = if self.glyph_amt > 0.001 { self } else { to };
        Pose {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            lean: mix(self.lean, to.lean),
            spin: mix(self.spin, to.spin),
            sy: mix(self.sy, to.sy),
            sx: Some(mix(self.width(), to.width())),
            focused: mix(self.focused, to.focused),
            gaze_angle: mix(self.gaze_angle, to.gaze_angle),
            gx: mix(self.gx, to.gx),
            gy: mix(self.gy, to.gy),
            open: eyes(self.open, to.open),
            squint: mix(self.squint, to.squint),
            slant: mix(self.slant, to.slant),
            wide: eyes(self.wide, to.wide),
            tall: eyes(self.tall, to.tall),
            tilt: eyes(self.tilt, to.tilt),
            down: eyes(self.down, to.down),
            curve: mix(self.curve, to.curve),
            scale: mix(self.scale, to.scale),
            turn: mix(self.turn, to.turn),
            color: mix(self.color, to.color),
            alpha: mix(self.alpha, to.alpha),
            glyph: shows.glyph,
            glyph_amt: mix(self.glyph_amt, to.glyph_amt),
            glyph_t: shows.glyph_t,
            alert_t: shows.alert_t,
            dots: shows.dots,
            still: self.still && to.still,
            burst: mix(self.burst, to.burst),
            reach: mix(self.reach, to.reach),
            room: self.room.max(to.room),
        }
    }

    /// How wide it is painted.
    pub(super) fn width(&self) -> f32 {
        self.sx.unwrap_or(1. + (1. - self.sy.clamp(0.6, 1.4)) * 0.4)
    }

    /// How far apart the furthest parts of a face are in the two, at most, in points.
    fn apart(&self, other: &Pose, size: f32) -> f32 {
        let by = |part: fn(&Pose) -> f32| (part(self) - part(other)).abs();
        // (The top of the head moves furthest: two radii above the foot it leans about.)
        let body = by(|p| p.x) + by(|p| p.y) + 2. * by(|p| p.lean) + 2. * by(|p| p.sy) + by(|p| p.spin);
        let looks = by(|p| p.gx).max(by(|p| p.gy)) + by(|p| p.gaze_angle) + by(|p| p.turn) + by(|p| p.focused);
        // (Half an eye's height is under a third of a radius.)
        let lids = by(|p| p.open[0]).max(by(|p| p.open[1])) + by(|p| p.squint) + by(|p| p.slant) + by(|p| p.curve) + by(|p| p.scale);
        let eyes = |part: fn(&Pose) -> [f32; 2]| (0..2).map(|eye| (part(self)[eye] - part(other)[eye]).abs()).fold(0., f32::max);
        let lids = lids + eyes(|p| p.wide) + eyes(|p| p.tall) + eyes(|p| p.tilt) + eyes(|p| p.down);
        let rest = by(|p| p.sx.unwrap_or(1.)) + by(|p| p.glyph_amt) + by(|p| p.dots) + by(|p| p.color) + by(|p| p.alpha) + by(|p| p.burst);
        super::paint::radius(size) * (body + looks + 0.3 * lids + rest)
    }
}

/// The springs, by what they move. Eyes are stiff and quick, the body soft and slow: the eyes lead.
#[derive(Clone, Debug)]
struct Springs {
    x: Spring,
    y: Spring,
    lean: Spring,
    sy: Spring,
    focused: Spring,
    gaze_angle: Spring,
    gx: Spring,
    gy: Spring,
    open: Spring,
    squint: Spring,
    slant: Spring,
    curve: Spring,
    scale: Spring,
    turn: Spring,
    color: Spring,
    alpha: Spring,
    glyph: Spring,
    dots: Spring,
    /// What's left of a flip cut short, turning back about the centre.
    spin: Spring,
    /// How deep a calm bot at work breathes (0 not at all, 1 fully).
    breath: Spring,
}

impl Springs {
    fn new() -> Self {
        let rest = Pose::rest();
        Springs {
            x: Spring::new(0., 4., 1.),
            y: Spring::new(0., 5., 1.),
            lean: Spring::new(0., 5., 0.9),
            sy: Spring::new(1., 10., 0.8),
            focused: Spring::new(0., 13., 1.),
            gaze_angle: Spring::new(0., 13., 1.),
            gx: Spring::new(rest.gx, 13., 1.),
            gy: Spring::new(rest.gy, 13., 1.),
            open: Spring::new(1., 12., 1.),
            squint: Spring::new(rest.squint, 11., 1.),
            slant: Spring::new(0., 11., 1.),
            curve: Spring::new(0., 11., 1.),
            scale: Spring::new(1., 9., 0.85),
            turn: Spring::new(0., 7., 0.95),
            color: Spring::new(1., 3.5, 1.),
            alpha: Spring::new(1., 3.5, 1.),
            glyph: Spring::new(0., 14., 1.),
            dots: Spring::new(0., 11., 1.),
            spin: Spring::new(0., 9., 1.),
            breath: Spring::new(0., 3., 1.),
        }
    }

    fn all(&mut self) -> [&mut Spring; 20] {
        [
            &mut self.x,
            &mut self.y,
            &mut self.lean,
            &mut self.sy,
            &mut self.focused,
            &mut self.gaze_angle,
            &mut self.gx,
            &mut self.gy,
            &mut self.open,
            &mut self.squint,
            &mut self.slant,
            &mut self.curve,
            &mut self.scale,
            &mut self.turn,
            &mut self.color,
            &mut self.alpha,
            &mut self.glyph,
            &mut self.dots,
            &mut self.spin,
            &mut self.breath,
        ]
    }
}

/// A short authored gesture on top of the springs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gesture {
    /// Both eyes, or one (0 left, 1 right); `double` shuts them again straight after.
    Blink { eye: Option<usize>, double: bool },
    /// A short stretch while waiting.
    Nudge,
    /// A full turn about the vertical axis.
    Turn,
    /// Sparks already in flight finish independently of the spin.
    Sparks,
    /// Lively Done: the one celebration.
    Celebrate { direction: f32 },
    /// Calm Done: a hop and one turn of the eyes.
    Finish { direction: f32 },
    /// Calm Needs you: a hop, and two as it starts to wait.
    Hop,
    HopTwice,
}

impl Gesture {
    fn length(self) -> f32 {
        match self {
            Gesture::Blink { eye: Some(_), .. } => 0.32,
            Gesture::Blink { double, .. } => if double { 0.75 } else { 0.48 },
            Gesture::Nudge => 0.6,
            Gesture::Turn => 1.6,
            Gesture::Sparks => 1.05,
            Gesture::Celebrate { .. } => CELEBRATION,
            Gesture::Finish { .. } => CALM_FINISH,
            Gesture::Hop => 0.62,
            Gesture::HopTwice => 1.06,
        }
    }
}

/// Offsets a gesture adds to the pose at time `t` into it.
#[derive(Clone, Copy, Debug, Default)]
struct Extra {
    y: f32,
    sy: f32,
    spin: f32,
    x: f32,
    lid: [f32; 2],
    turn: f32,
    burst: f32,
}

/// Step response of a critically damped spring. A blink closes quickly,
/// opens just past neutral, then settles. A second blink can overlap the tail.
fn response(elapsed: f32, rate: f32) -> f32 {
    let t = elapsed.max(0.) * rate;
    1. - (1. + t) * (-t).exp()
}

/// Half a sine over `u` from 0 to 1, nothing outside it.
fn arch(u: f32) -> f32 {
    if (0. ..=1.).contains(&u) { (PI * u).sin() } else { 0. }
}

/// A hop `height` radii high: a crouch, the hop, the landing.
fn hop(e: &mut Extra, t: f32, height: f32) {
    let air = arch((t - 0.07) / 0.3);
    e.y -= height * air;
    e.sy += 0.025 * air - 0.035 * (arch(t / 0.07) + arch((t - 0.37) / 0.2));
}

impl Gesture {
    fn extra(self, t: f32) -> Extra {
        let mut e = Extra::default();
        match self {
            Gesture::Blink { eye: Some(i), .. } => {
                let phase = t / 0.32;
                e.lid[i] = 0.96 * (phase / 0.42).min((1. - phase) / 0.58);
            }
            Gesture::Blink { eye: None, double } => {
                let lid = |at| response(t - at, 26.);
                let mut dip = 0.95 * lid(0.) - 1.03 * lid(0.15) + 0.08 * lid(0.30);
                if double {
                    dip += 0.95 * (lid(0.37) - lid(0.48));
                }
                e.lid = [dip, dip];
            }
            Gesture::Nudge => {
                let lift = (PI * t / 0.6).sin();
                e.sy = 0.05 * lift;
                e.y = 0.026 * lift;
            }
            Gesture::Turn => {
                // Critically damped approach to one revolution.
                e.turn = TAU * response(t, 6.2);
            }
            Gesture::Sparks => {
                let b = (t - 0.3) / 0.75;
                if b > 0. && b < 1. { e.burst = b }
            }
            Gesture::Celebrate { direction } => {
                // Wind up, accelerate, coast, then brake to rest. Integrate the
                // speed curve so position and velocity meet at each boundary.
                let time = (t - 0.14).max(0.);
                let travel = 3. * TAU;
                let speed = (travel + 0.5) / (0.15 + (COAST_END - 0.54) + BRAKE / 4.);
                let angle = if time < 0.24 {
                    -0.25 * (1. - (PI * time / 0.24).cos())
                } else if time < 0.54 {
                    -0.5 + speed * (time - 0.24).powi(2) / 0.6
                } else if time < COAST_END {
                    -0.5 + speed * (time - 0.39)
                } else {
                    travel - speed * BRAKE / 4. * ((COAST_END + BRAKE - time).max(0.) / BRAKE).powi(4)
                };
                let brake = (time - COAST_END).max(0.);
                let wobble = if brake < BRAKE {
                    ((brake - 0.4).max(0.) / 0.5).powi(2)
                } else {
                    ((BRAKE + 0.55 - brake).max(0.) / 0.55).powf(1.6)
                };
                e.turn = direction * angle;
                e.spin = direction * (angle / 3. + 11_f32.to_radians() * wobble * (9.2 * brake).sin());
                e.x = direction * 0.052 * ((9.2 * brake).cos() - 1.) * wobble;
                e.y = 0.023 * (18.4 * brake).sin() * wobble;
            }
            Gesture::Finish { direction } => {
                let air = arch((t - 0.1) / 0.42);
                e.y = -0.13 * air;
                e.sy = 0.025 * air - 0.035 * arch(t / 0.1) - 0.03 * arch((t - 0.52) / 0.25);
                let round = ((t - 0.06) / 0.6).clamp(0., 1.);
                e.turn = direction * TAU * round * round * (3. - 2. * round);
            }
            Gesture::Hop => hop(&mut e, t, 0.15),
            Gesture::HopTwice => {
                hop(&mut e, t, 0.15);
                hop(&mut e, t - 0.46, 0.09);
            }
        }
        e
    }
}

/// Time is rebased past this many seconds, so f32 clocks keep their precision for good.
const REBASE: f32 = 4096.;

/// One breath of a calm bot at work, and how far it leans and sinks (a third of a point in a list).
const BREATH: f32 = 4.4;
const BREATH_LEAN: f32 = 0.014;
const BREATH_SINK: f32 = 0.008;
/// Between frames of that breath, which moves under a tenth of a point meanwhile.
const BREATH_FRAME: f32 = 1. / 12.;

/// How far anything of a face may be from where it's drawn, in points: a tenth of a pixel on a sharp
/// display. Nothing is drawn again for less.
const UNSEEN: f32 = 0.05;
/// How finely a face looks ahead for when it will be further than that (s), and how many times.
const AHEAD: f32 = 1. / 120.;
const LOOKS: u8 = 9;
/// What was due longer ago than this (s) came while nobody drew it: it isn't played late.
const MISSED: f32 = 1.;

/// A bot stops hopping for you, or up close nudging you, this long after it started to wait: you've
/// seen it, or you're away. It keeps looking at you.
const HOPS_FOR: f32 = 600.;

/// A bot's motion: its state, springs, gestures and timers. One per bot: every copy on screen
/// draws the same motion at its own size, so a bot moves as one creature wherever it shows.
#[derive(Clone, Debug)]
pub struct Motion {
    pub state: State,
    pub temper: Temperament,
    reduced: bool,
    manner: Manner,
    /// Someone points at it, or it has the keyboard's focus.
    pointed: bool,
    /// The work its next finish ends took a while.
    long_work: bool,
    /// When something last went on around it: it was made, changed, pointed at or given something
    /// to look at.
    stirred: f32,
    rng: Rng,
    t: f32,
    since: f32,
    springs: Springs,
    gestures: Vec<(Gesture, f32)>,
    next_blink: f32,
    next_glance: f32,
    next_gesture: f32,
    /// A calm idle bot is looking aside, and will look back.
    aside: bool,
    glyph: Glyph,
    glyph_t: f32,
    alert_t: f32,
    /// Where it is in its breath. A clock of its own, which wraps where the breath does.
    breath_t: f32,
}

/// Whether the eyes show (not shut for the state, not hidden in a symbol).
fn eyes_show(state: State, glyph: Glyph, since: f32) -> bool {
    !matches!(state, State::Offline | State::Asleep) && !(glyph != Glyph::None && since > 0.22)
}

impl Motion {
    pub fn new(seed: u64, face: &str, manner: Manner) -> Self {
        let mut rng = Rng::new(seed);
        let temper = Temperament::of(face);
        let first_blink = rng.range(1.0, 6.0);
        let first_glance = rng.range(3.0, 9.0);
        let mut m = Motion {
            state: State::Idle,
            temper,
            reduced: false,
            manner,
            pointed: false,
            long_work: false,
            stirred: 0.,
            rng,
            t: 0.,
            since: 100.,
            springs: Springs::new(),
            gestures: Vec::new(),
            next_blink: first_blink,
            next_glance: first_glance,
            next_gesture: f32::INFINITY,
            aside: false,
            glyph: Glyph::None,
            glyph_t: 0.,
            alert_t: 0.,
            breath_t: 0.,
        };
        m.retarget();
        m.springs.all().into_iter().for_each(|s| s.snap());
        m
    }

    /// Starts in `state` at rest, as a bot already in it is first drawn: no entry gesture, ever, on
    /// first drawing (a list scrolled, the app relaunched, a client reconnected).
    pub fn settled_in(seed: u64, face: &str, state: State, manner: Manner) -> Self {
        let mut m = Motion::new(seed, face, manner);
        m.settle(state);
        m
    }

    /// It has been in its state for `seconds` already: how long a bot has waited on you is the
    /// box's to say, not since this app first drew it.
    pub fn held_for(&mut self, seconds: f32) {
        self.since = self.since.max(seconds);
        self.plan_state_timers();
    }

    /// Whether the work it finishes next took a while: its finish throws sparks in a list too.
    pub fn worked_long(&mut self, long: bool) {
        self.long_work = long;
    }

    /// Whether it moves in full: drawn up close, or pointed at. One that needs you or can't be
    /// reached has nothing livelier to show in a list.
    fn lively(&self) -> bool {
        self.manner == Manner::Lively || (self.pointed && !self.reduced && !matches!(self.state, State::NeedsYou | State::Offline))
    }

    /// Something goes on around it: up close, it's awake for a while.
    pub fn stir(&mut self) {
        self.stirred = self.t;
    }

    /// How much a bot up close sways while it has nothing to do (0 to 1).
    fn sway(&self) -> f32 {
        let gone = ((self.t - self.stirred - SWAYS_FOR) / STANDS_IN).clamp(0., 1.);
        1. - gone * gone * (3. - 2. * gone)
    }

    /// Someone points at it (or its row has the keyboard's focus), or no longer does. It answers
    /// at once; what it was doing as they leave plays out.
    pub fn point(&mut self, on: bool) {
        if self.pointed == on {
            return;
        }
        self.pointed = on;
        self.stir();
        if self.reduced || self.state == State::Offline || self.manner == Manner::Lively {
            return;
        }
        let free = self.gestures.iter().all(|(g, _)| matches!(g, Gesture::Sparks));
        if self.state == State::NeedsYou {
            if on && free {
                self.gestures.push((Gesture::Hop, self.t));
            }
            return;
        }
        self.retarget();
        self.plan_state_timers();
        if !on {
            return;
        }
        match self.state {
            State::Working => self.next_gesture = self.t + 0.12,
            State::Idle | State::Done => {
                if free {
                    self.gestures.push((Gesture::Blink { eye: None, double: false }, self.t));
                }
                self.next_glance = self.t + 0.5;
            }
            State::Blocked if self.alert_t >= SHAKE => self.alert_t = 0.,
            _ => {}
        }
    }

    /// Moves, or holds each state's still pose (Reduce Motion).
    pub fn set_reduced(&mut self, reduced: bool) {
        if self.reduced != reduced {
            self.reduced = reduced;
            self.settle(self.state);
        }
    }

    pub fn reduced(&self) -> bool {
        self.reduced
    }

    /// How long its answer to a state it was seen entering plays: a finish, a shake.
    pub fn reaction(&self) -> f32 {
        match self.state {
            State::Done if self.lively() => CELEBRATION,
            State::Done => CALM_FINISH,
            State::Blocked if self.lively() => ALERT_PERIOD,
            State::Blocked => SHAKE,
            _ => 0.,
        }
    }

    pub fn now(&self) -> f32 {
        self.t
    }

    /// How long it's been in its state, in seconds (100 for one it was first drawn in).
    pub fn since(&self) -> f32 {
        self.since
    }

    /// Whether a gesture is under way (a blink, a glance's turn, the celebration).
    pub fn gesturing(&self) -> bool {
        !self.gestures.is_empty()
    }

    /// Puts the state's entry behind it: where it would be long after the change.
    fn settle_entry(&mut self) {
        self.since = self.since.max(100.);
        self.alert_t = self.alert_t.max(SHAKE);
        if self.state == State::Done {
            self.springs.open.target = 1.;
            self.springs.curve.target = 0.;
        }
    }

    /// Goes to `state` settled in it, as a copy first drawn in it would: no entry gesture. For a
    /// change no one saw happen (a bot back from offline after a reconnect, a change held while no
    /// copy was drawn), which must never replay.
    pub fn settle(&mut self, state: State) {
        self.gestures.clear();
        self.state = state;
        self.since = 100.;
        self.retarget();
        self.settle_entry();
        self.springs.all().into_iter().for_each(|s| s.snap());
        self.glyph = self.state_glyph();
        self.plan_state_timers();
    }

    /// Moves with the temperament of `face` from now on (the bot's saved face, changed).
    pub fn set_face(&mut self, face: &str) {
        self.temper = Temperament::of(face);
        self.retarget();
    }

    /// Changes state, as seen live: the acknowledging gesture, then the new posture.
    pub fn set_state(&mut self, state: State) {
        if state == self.state {
            return;
        }
        // One-shots don't hold the new state up: what's left of them goes into the springs.
        self.cut_gestures();
        if self.reduced {
            self.settle(state);
            return;
        }
        self.state = state;
        self.since = 0.;
        self.stir();
        if state == State::Blocked {
            self.alert_t = 0.;
        }
        self.retarget();
        let blinking = self.gestures.iter().any(|(g, _)| matches!(g, Gesture::Blink { .. }));
        match state {
            State::Done => {
                let direction = if self.rng.chance(0.5) { 1. } else { -1. };
                if self.lively() {
                    self.gestures.push((Gesture::Celebrate { direction }, self.t));
                    self.gestures.push((Gesture::Sparks, self.t));
                } else {
                    self.gestures.push((Gesture::Finish { direction }, self.t));
                    if self.long_work {
                        self.gestures.push((Gesture::Sparks, self.t));
                    }
                }
            }
            State::NeedsYou if !self.lively() => self.gestures.push((Gesture::HopTwice, self.t)),
            State::Offline | State::Asleep => {}
            // A blink under way is the acknowledgement; one isn't started on top of it.
            _ if blinking => {}
            _ => self.gestures.push((Gesture::Blink { eye: None, double: false }, self.t)),
        }
        self.plan_state_timers();
    }

    fn plan_state_timers(&mut self) {
        let t = if self.state == State::Done { self.t + (self.reaction() - self.since).max(0.) } else { self.t };
        let tm = self.temper;
        self.aside = false;
        if self.lively() {
            self.next_blink = t + self.rng.range(1.2, 3.0) * tm.blink_every;
            self.next_glance = match self.state {
                State::Idle | State::Done => t + self.rng.range(2.5, 5.5) * tm.glance_every,
                State::Working | State::NeedsYou => t + self.rng.range(0.5, 1.4),
                _ => f32::INFINITY,
            };
            self.next_gesture = match self.state {
                State::Working => t + self.rng.range(1.2, 2.4),
                State::NeedsYou => t + self.rng.range(0.5, 1.2),
                _ => f32::INFINITY,
            };
        } else {
            self.next_blink = t + self.rng.range(4., 14.) * tm.blink_every;
            self.next_glance = match self.state {
                State::Idle | State::Done => t + self.rng.range(4., 34.) * tm.glance_every,
                State::Working | State::Thinking => t + self.rng.range(2., 5.),
                _ => f32::INFINITY,
            };
            self.next_gesture = if self.state == State::NeedsYou { t + self.hop_in() } else { f32::INFINITY };
        }
    }

    /// Until a bot that waits on you hops again: often at first, then seldom, then no more.
    fn hop_in(&self) -> f32 {
        let gap = if self.since < 60. { 10. } else { 30. };
        if self.since + gap < HOPS_FOR { gap } else { f32::INFINITY }
    }

    /// Folds what's left of the gestures under way into the springs (blinks carry on).
    fn cut_gestures(&mut self) {
        let now = self.t;
        let (blinks, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.gestures).into_iter().partition(|(g, _)| matches!(g, Gesture::Blink { .. } | Gesture::Sparks));
        self.gestures = blinks;
        for (g, start) in rest {
            let e = g.extra(now - start);
            self.springs.y.x += e.y;
            self.springs.sy.x += e.sy;
            self.springs.x.x += e.x;
            // Carry both position and velocity across a mid-spin interruption.
            let prev = g.extra((now - start - 0.001).max(0.));
            self.springs.turn.x += (e.turn + PI).rem_euclid(TAU) - PI;
            self.springs.turn.v += (e.turn - prev.turn) * 1000.;
            self.springs.spin.v += (e.spin - prev.spin) * 1000.;
            // A flip under way turns back about the centre, the short way round.
            self.springs.spin.x += (e.spin + PI).rem_euclid(TAU) - PI;
        }
    }

    /// The symbol this state shows, if any.
    pub fn state_glyph(&self) -> Glyph {
        match self.state {
            // In a list it keeps its face, looking up: a symbol there reads as another bot.
            State::Thinking if self.lively() => Glyph::Dots,
            State::Blocked => Glyph::Alert,
            _ => Glyph::None,
        }
    }

    /// Each state's posture: what the springs head for.
    fn retarget(&mut self) {
        let glyph = self.state_glyph();
        let lively = self.lively();
        let tm = self.temper;
        let s = &mut self.springs;
        s.glyph.target = if glyph == Glyph::None { 0. } else { 1. };
        if glyph != Glyph::None {
            s.dots.target = if glyph == Glyph::Dots { 1. } else { 0. };
            if s.glyph.x == 0. {
                s.dots.snap();
                self.glyph_t = 0.;
                self.alert_t = 0.;
            }
            self.glyph = glyph;
        }
        let gx;
        let gy;
        let (x, y, lean, sy, open, squint, slant, curve, scale, color, alpha);
        match self.state {
            State::Idle => {
                (x, y, lean, sy) = (0., 0., 0., 1.);
                (open, squint, slant, curve, scale) = (tm.rest_open, tm.rest_squint, 0., 0., tm.rest_scale);
                (gx, gy) = (if lively { s.gx.target.clamp(-0.14, 0.14) } else { 0. }, -tm.look_up);
                (color, alpha) = (1., 1.);
            }
            State::Working => {
                // Narrowed, intent eyes on its work: reads apart from idle even standing still.
                (x, y, lean, sy) = (0.03, 0.035, 0.07, 0.985);
                (open, squint, slant, curve, scale) = (0.6, 0.04, -0.12, 0., 1.0);
                (gx, gy) = (0.115, 0.09);
                (color, alpha) = (1., 1.);
            }
            State::Thinking if !lively => {
                // At work, looking up from it.
                (x, y, lean, sy) = (0.03, 0.035, 0.07, 0.985);
                (open, squint, slant, curve, scale) = (0.95, 0.06, 0., 0., 1.);
                (gx, gy) = (0.2, -0.2);
                (color, alpha) = (1., 1.);
            }
            State::Thinking => {
                (x, y, lean, sy) = (0., -0.01, -0.06, 1.0);
                (open, squint, slant, curve, scale) = (0.9, 0.12, 0.06, 0., 0.96);
                (gx, gy) = (0.15, -0.17);
                (color, alpha) = (1., 1.);
            }
            State::NeedsYou if !lively => {
                // Upright, wide-eyed, looking straight at you.
                (x, y, lean, sy) = (0., 0., 0., 1.);
                (open, squint, slant, curve, scale) = (1.12, 0., 0., 0., 1.08);
                (gx, gy) = (0., -0.05);
                (color, alpha) = (1., 1.);
            }
            State::NeedsYou => {
                (x, y, lean, sy) = (0., 0.044, -0.052, 0.99);
                (open, squint, slant, curve, scale) = (0.8, 0., 0.08, 0., 0.90);
                (gx, gy) = (0., 0.06);
                (color, alpha) = (1., 1.);
            }
            State::Blocked => {
                (x, y, lean, sy) = (0., 0.05, 0., 0.97);
                (open, squint, slant, curve, scale) = (0.74, 0., 0.55, 0., 0.96);
                (gx, gy) = (0., 0.08);
                (color, alpha) = (1., 1.);
            }
            State::Done => {
                // Smiling eyes: the lower lids high, a dome over each.
                (x, y, lean, sy) = (0., 0., 0., 1.);
                (open, squint, slant, curve, scale) = (1.1, 0.62, 0., 0., 0.86);
                (gx, gy) = (0., -0.04);
                (color, alpha) = (1., 1.);
            }
            State::Offline => {
                // Quieter, never gone: a faded tint of its colour, drawn whole (the theme's
                // offline tone keeps it clear of what it sits on), its eyes shut.
                (x, y, lean, sy) = (0., 0.04, 0., 0.98);
                (open, squint, slant, curve, scale) = (0., 0., 0., 0., 1.0);
                (gx, gy) = (0., 0.11);
                (color, alpha) = (0., 1.);
            }
            State::Asleep => {
                (x, y, lean, sy) = (0., 0.05, -0.13, 0.965);
                (open, squint, slant, curve, scale) = (0., 0., 0., 0.85, 1.0);
                (gx, gy) = (-0.09, 0.09);
                (color, alpha) = (1., 1.);
            }
        }
        s.x.target = x;
        s.y.target = y;
        s.lean.target = lean;
        s.sy.target = sy;
        s.open.target = open;
        s.squint.target = squint;
        s.slant.target = slant;
        s.curve.target = curve;
        s.scale.target = scale;
        (s.focused.target, s.gaze_angle.target) = match self.state {
            State::Working => (1., 0.12),
            State::Thinking if !lively => (1., 0.3),
            State::NeedsYou if !lively => (1., 0.),
            State::Asleep => (1., -0.025),
            State::Offline => (1., 0.),
            _ => (0., 0.),
        };
        s.gx.target = gx;
        s.gy.target = gy;
        s.breath.target = if !lively && !self.reduced && matches!(self.state, State::Working | State::Thinking) { 1. } else { 0. };
        s.color.target = color;
        s.alpha.target = alpha;
        s.turn.target = 0.;
        s.spin.target = 0.;
        // Asleep's eyes drift shut; everything else moves at its usual pace.
        s.open.w = if self.state == State::Asleep { 3.2 } else { 12. };
    }

    /// Retarget posture, preserving the velocity of every spring. The clock
    /// is shared across poses and copies, including when a view renders again.
    fn posture(&mut self) {
        // Calm is each state's resting posture. What only sways it is drawn all the time or not at
        // all: a sway that runs on while nothing is drawn shows as a jump at the next blink.
        if !self.lively() {
            return;
        }
        let (t, sway) = (self.t, self.sway());
        let s = &mut self.springs;
        match self.state {
            State::Working => {
                let beat = (TAU * 1.6 * t).sin();
                s.lean.target = (4. + 2.5 * beat).to_radians();
                s.sy.target = 1. - 0.02 * beat.max(0.);
                s.y.target = (1.5 + 3. * beat.max(0.)) / 114.;
            }
            State::NeedsYou => {
                s.lean.target = (-3. + 4. * sway * (0.25 * t).sin()).to_radians();
                s.x.target = 0.035 * sway * (0.2 * t).sin();
                s.y.target = (5. + 1.5 * sway * (0.35 * t).sin()) / 114.;
            }
            State::Idle => {
                s.lean.target = sway * (1.5 * (0.5 * t).sin() + 0.6 * (0.17 * t).sin()).to_radians();
                s.x.target = sway * (0.27 * t).sin() / 114.;
                s.y.target = 0.011 * sway * (0.85 * t).sin();
                s.sy.target = 1. + 0.007 * sway * (0.85 * t).sin();
            }
            State::Asleep => {
                let breath = 0.018 * (TAU * t / 4.6).sin();
                s.sy.target = 0.965 + breath;
                s.y.target = 0.05 - breath * 0.5;
            }
            State::Done => {
                s.y.target = if self.since < CELEBRATION { -0.022 * (1.6 * t).sin().abs() } else { 0. };
            }
            _ => {}
        }
    }

    /// Steps the motion on by `dt` seconds: the clocks by all of it, however long it slept.
    pub fn step(&mut self, dt: f32) {
        let dt = dt.max(0.);
        self.t += dt;
        self.since = (self.since + dt).min(1000.);
        self.glyph_t = (self.glyph_t + dt) % DOT_PERIOD;
        self.breath_t = (self.breath_t + dt) % BREATH;
        self.alert_t = if self.lively() { (self.alert_t + dt) % ALERT_PERIOD } else { (self.alert_t + dt).min(ALERT_PERIOD) };
        if self.t > REBASE {
            self.rebase();
        }
        if self.reduced {
            self.gestures.clear();
            self.retarget();
            self.settle_entry();
            self.glyph = self.state_glyph();
        }
        if !self.reduced {
            self.posture();
        }
        let wanted = self.state_glyph();
        // Springs: a long sleep has settled them anyway.
        let long = dt > 1.;
        for s in self.springs.all() {
            if self.reduced || long { s.snap() } else { s.step(dt) }
        }
        // A timer wake belongs to the end of the elapsed interval. Integrating a
        // new gaze over the preceding rest would skip the whole glance.
        if !self.reduced {
            self.events(self.t);
        }
        let now = self.t;
        self.gestures.retain(|(g, start)| now - start < g.length());
        if wanted == Glyph::None && self.springs.glyph.x < 0.0001 {
            self.springs.glyph.snap();
            self.glyph = Glyph::None;
        }
    }

    fn rebase(&mut self) {
        let shift = (self.t / REBASE).floor() * REBASE;
        self.t -= shift;
        for at in [&mut self.next_blink, &mut self.next_glance, &mut self.next_gesture] {
            *at -= shift;
        }
        for (_, start) in self.gestures.iter_mut() {
            *start -= shift;
        }
        self.stirred -= shift;
    }

    fn events(&mut self, t: f32) {
        let tm = self.temper;
        let blinking = self.gestures.iter().any(|(g, _)| matches!(g, Gesture::Blink { .. } | Gesture::Celebrate { .. } | Gesture::Finish { .. }));
        let lively = self.lively();
        let eyes_open = eyes_show(self.state, self.state_glyph(), self.since);
        if t >= self.next_blink {
            let (lo, hi) = match self.state {
                State::Idle | State::Done if !lively => (12., 28.),
                State::Working | State::Thinking if !lively => (7., 14.),
                State::NeedsYou if !lively => if self.since < HOPS_FOR { (6., 12.) } else { (12., 28.) },
                State::Idle | State::Done => (6.0, 14.0),
                State::Working => (2.8, 5.5),
                State::Thinking => (3.0, 6.0),
                State::NeedsYou => (4.0, 8.0),
                State::Blocked => (5.0, 8.0),
                _ => (8.0, 12.0),
            };
            let missed = t - self.next_blink > MISSED;
            self.next_blink = t + self.rng.range(if missed { 1. } else { lo }, hi) * tm.blink_every;
            if eyes_open && !blinking && !missed {
                let quiet = matches!(self.state, State::Idle | State::Done);
                let eye = (quiet && self.rng.chance(tm.one_eye)).then(|| if self.rng.chance(0.5) { 0 } else { 1 });
                let double = eye.is_none() && self.rng.chance(0.14);
                self.gestures.push((Gesture::Blink { eye, double }, t));
            }
        }
        if t - self.next_glance > MISSED {
            // (Each in its own time, not all of them as their window comes back.)
            self.next_glance = t + self.rng.range(1., 10.);
        }
        if t >= self.next_glance && !lively {
            self.calm_glance(t);
        }
        if t >= self.next_glance {
            self.next_glance = match self.state {
                State::Idle | State::Done => t + self.rng.range(8.0, 16.0) * tm.glance_every,
                State::Working => t + self.rng.range(1.2, 2.4),
                State::NeedsYou if self.since < 60. => t + self.rng.range(3., 6.),
                State::NeedsYou if self.since < HOPS_FOR => t + self.rng.range(12., 28.),
                _ => f32::INFINITY,
            };
            let s = &mut self.springs;
            match self.state {
                State::Idle | State::Done => {
                    // Looks up and to one side, across, or back to you; never where it already is.
                    let at_home = s.gx.target.abs() <= 0.02;
                    let side = if s.gx.target > 0.02 { -1. } else if s.gx.target < -0.02 || self.rng.chance(0.5) { 1. } else { -1. };
                    let home = !at_home && self.rng.chance(0.3);
                    s.gx.target = if home { 0. } else { side * self.rng.range(0.08, 0.15) };
                    s.gy.target = -tm.look_up - if home { 0. } else { self.rng.range(-0.02, 0.07) };
                    // The head turns a touch with the eyes, on its slower springs.
                    s.lean.target = s.gx.target * 0.12;
                    s.x.target = s.gx.target * 0.08;
                }
                State::Working => {
                    s.gx.target = 0.115 + self.rng.range(-0.053, 0.053);
                    s.gy.target = self.rng.range(0.06, 0.11);
                }
                State::NeedsYou => {
                    let side = if self.rng.chance(0.5) { -1. } else { 1. };
                    s.gx.target = side * self.rng.range(0.09, 0.13);
                    s.gy.target = self.rng.range(0.03, 0.07);
                }
                _ => {}
            }
        }
        if t >= self.next_gesture {
            match self.state {
                State::Working => {
                    self.gestures.push((Gesture::Turn, t));
                    self.next_gesture = t + self.rng.range(6., 9.);
                }
                State::NeedsYou if !lively => {
                    self.gestures.push((Gesture::Hop, t));
                    self.next_gesture = t + self.hop_in();
                }
                State::NeedsYou => {
                    self.gestures.push((Gesture::Nudge, t));
                    self.next_gesture = t + if self.since < 60. { self.rng.range(4., 7.) } else { self.hop_in() };
                }
                _ => self.next_gesture = f32::INFINITY,
            }
        }
    }

    /// Where a calm bot looks next: aside for a moment and back to you, or along its work.
    fn calm_glance(&mut self, t: f32) {
        let side = if self.rng.chance(0.5) { -1. } else { 1. };
        let s = &mut self.springs;
        match self.state {
            State::Idle | State::Done => {
                self.aside = !self.aside;
                let up = self.temper.look_up;
                if self.aside {
                    self.next_glance = t + self.rng.range(3., 5.5);
                    s.gx.target = side * self.rng.range(0.09, 0.15);
                    s.gy.target = -up - self.rng.range(-0.02, 0.07);
                    s.lean.target = side * 0.03;
                } else {
                    self.next_glance = t + self.rng.range(20., 42.) * self.temper.glance_every;
                    (s.gx.target, s.gy.target, s.lean.target) = (0., -up, 0.);
                }
            }
            State::Working => {
                self.next_glance = t + self.rng.range(3.5, 7.);
                let across = if s.gx.target > 0.115 { -1. } else { 1. };
                s.gx.target = 0.115 + across * self.rng.range(0.045, 0.075);
                s.gy.target = 0.09 + self.rng.range(-0.03, 0.02);
            }
            State::Thinking => {
                self.next_glance = t + self.rng.range(5., 9.);
                s.gx.target = if s.gx.target > 0.1 { 0.2 - self.rng.range(0.2, 0.3) } else { 0.2 };
                s.gy.target = -0.2 + self.rng.range(-0.02, 0.03);
            }
            _ => self.next_glance = f32::INFINITY,
        }
    }

    /// All copies share the pose. Sparks stay closer to a small face.
    pub fn pose(&self, size: f32) -> Pose {
        let s = &self.springs;
        let mut e = Extra::default();
        for (g, start) in &self.gestures {
            let x = g.extra(self.t - start);
            e.y += x.y;
            e.sy += x.sy;
            e.spin += x.spin;
            e.x += x.x;
            e.turn += x.turn;
            e.burst = e.burst.max(x.burst);
            e.lid[0] = e.lid[0].max(x.lid[0]);
            e.lid[1] = e.lid[1].max(x.lid[1]);
        }
        let breath = s.breath.x * (TAU * self.breath_t / BREATH).sin();
        let reach = (size / 64.).clamp(0.45, 1.);
        let open = s.open.x.max(0.);
        Pose {
            x: s.x.x + e.x,
            y: s.y.x + e.y + BREATH_SINK * breath,
            lean: s.lean.x + BREATH_LEAN * breath,
            spin: e.spin + s.spin.x,
            sy: s.sy.x + e.sy,
            focused: s.focused.x,
            gaze_angle: s.gaze_angle.x,
            gx: s.gx.x,
            gy: s.gy.x,
            open: [open * (1. - e.lid[0]), open * (1. - e.lid[1])],
            squint: s.squint.x,
            slant: s.slant.x,
            curve: s.curve.x,
            scale: s.scale.x,
            turn: s.turn.x + e.turn,
            color: s.color.x.clamp(0., 1.),
            alpha: s.alpha.x.clamp(0., 1.),
            glyph: self.glyph,
            glyph_amt: s.glyph.x.clamp(0., 1.),
            glyph_t: self.glyph_t,
            alert_t: self.alert_t,
            dots: s.dots.x.clamp(0., 1.),
            still: self.reduced,
            burst: e.burst,
            reach,
            ..Pose::rest()
        }
    }

    /// Seconds until a copy `size` points large needs its next frame: 0 for the display's next one,
    /// else once it has moved far enough to be seen, or its next event. What rests may hold still
    /// [`UNSEEN`] off its place.
    pub fn next_frame_in(&self, size: f32) -> f32 {
        if self.reduced { return f32::INFINITY }
        let lively = self.lively();
        let rest = match self.state {
            State::Thinking | State::Working if !lively => self.next_event_in().min(BREATH_FRAME),
            State::Blocked if self.alert_t < SHAKE => 0.,
            State::Blocked if lively => ALERT_PERIOD - self.alert_t,
            State::Thinking | State::Working | State::Asleep if lively => 0.,
            State::NeedsYou | State::Idle if lively && self.sway() > 0. => 0.,
            _ => self.next_event_in(),
        };
        if rest > 0. && self.moves(size) { rest.min(self.seen_moving_in(size)) } else { rest }
    }

    /// Whether it stands: nothing of it moves until its next event.
    pub fn rests(&self, size: f32) -> bool {
        self.reduced || !self.moves(size)
    }

    /// Whether anything is still on its way, further from its place than can be seen.
    fn moves(&self, size: f32) -> bool {
        let eps = UNSEEN / super::paint::radius(size);
        let mut springs = self.springs.clone();
        // (The breath's own amount moves the body by a small part of it.)
        let breath_rests = springs.breath.settled(eps / (2. * BREATH_LEAN + BREATH_SINK));
        springs.breath.snap();
        !self.gestures.is_empty() || !breath_rests || springs.all().into_iter().any(|s| !s.settled(eps))
    }

    /// How soon what moves is far enough from where it is now to be seen: the end of a glance is so
    /// slow that most of its frames would show the one before again. 0 when the display's next
    /// frame shows it; never so long that it counts as resting.
    fn seen_moving_in(&self, size: f32) -> f32 {
        let (here, mut ahead) = (self.pose(size), self.clone());
        let looks = (1..LOOKS).find(|_| {
            ahead.step(AHEAD);
            ahead.pose(size).apart(&here, size) >= UNSEEN
        });
        match looks.unwrap_or(LOOKS) {
            1 | 2 => 0.,
            looks => f32::from(looks) * AHEAD,
        }
    }

    /// Seconds until the next timed event (a blink, a glance, a gesture).
    pub fn next_event_in(&self) -> f32 {
        if self.reduced {
            return f32::INFINITY;
        }
        let blink = if eyes_show(self.state, self.state_glyph(), self.since) { self.next_blink } else { f32::INFINITY };
        (blink.min(self.next_glance).min(self.next_gesture) - self.t).max(0.)
    }
}

#[cfg(test)]
mod tests {
    use super::{CALM_FINISH, CELEBRATION, Glyph, HOPS_FOR, Manner, Motion, State, UNSEEN, seed_of};

    const MANNERS: [Manner; 2] = [Manner::Calm, Manner::Lively];

    fn settled(state: State, manner: Manner) -> Motion {
        Motion::settled_in(seed_of("bot_ada"), "calm", state, manner)
    }

    fn size_of(manner: Manner) -> f32 {
        if manner == Manner::Calm { 40. } else { 72. }
    }

    /// Runs `m` for `seconds` as a view draws it: a frame at 60 Hz while it moves, asleep between.
    /// `each` sees it after every frame; the frames drawn are returned.
    fn run(m: &mut Motion, size: f32, seconds: f32, mut each: impl FnMut(&Motion, f32)) -> usize {
        let (mut t, mut frames) = (0., 0);
        while t < seconds {
            let dt = m.next_frame_in(size).max(1. / 60.).min(seconds - t + 0.001);
            m.step(dt);
            t += dt;
            frames += 1;
            each(m, t);
        }
        frames
    }

    /// Each state has a still pose of its own that reads without motion: what a bot shows with
    /// Reduce Motion on, and between its gestures.
    #[test]
    fn every_state_has_a_still_pose_of_its_own() {
        for manner in MANNERS {
            let pose = |state| settled(state, manner).pose(28.);
            let (idle, working) = (pose(State::Idle), pose(State::Working));
            assert!(working.open[0] < idle.open[0] - 0.3 && working.gy > idle.gy + 0.1, "working: narrowed eyes, down at its work");
            assert!(working.lean > 0.05, "working leans in");
            assert_eq!((pose(State::Blocked).glyph, pose(State::Blocked).glyph_amt), (Glyph::Alert, 1.), "blocked: exclamation mark");
            assert!(pose(State::Done).squint > 0.5 && pose(State::Done).open[0] > 0.9, "done: smiling eyes, settled");
            assert!(pose(State::Offline).color < 0.5 && pose(State::Offline).alpha == 1. && pose(State::Offline).open[0] < 0.01, "offline: a faded tint, drawn whole, eyes shut");
            assert!(pose(State::Asleep).open[0] < 0.01 && pose(State::Asleep).curve > 0.5, "asleep: eyes shut as ∪");
        }
        let calm = |state| settled(state, Manner::Calm).pose(40.);
        let lively = |state| settled(state, Manner::Lively).pose(72.);
        assert_eq!((lively(State::Thinking).glyph, lively(State::Thinking).glyph_amt), (Glyph::Dots, 1.), "thinking, up close: three dots");
        let thinking = calm(State::Thinking);
        assert_eq!((thinking.glyph, thinking.glyph_amt), (Glyph::None, 0.), "thinking, in a list: its face");
        assert!(thinking.lean > 0.05 && thinking.gy < -0.15 && thinking.open[0] > 0.9, "at work, looking up from it");
        assert!(lively(State::NeedsYou).lean < -0.04 && lively(State::NeedsYou).open[0] < 0.9, "waiting, up close: tilted, lowered lids");
        let waiting = calm(State::NeedsYou);
        assert!(waiting.lean == 0. && waiting.open[0] > 1.1 && waiting.gx == 0. && waiting.focused == 1., "waiting, in a list: upright, wide eyes on you");
    }

    /// A bot first drawn in a state starts settled in it: no entry gesture on mount, ever. One that
    /// changes while it's drawn plays the change once: Done's finish, a blink for the others.
    #[test]
    fn a_change_plays_once_and_a_first_drawing_plays_nothing() {
        for manner in MANNERS {
            let size = size_of(manner);
            for &state in State::ALL {
                assert!(!settled(state, manner).gesturing(), "{state:?}, {manner:?}: nothing plays as it's first drawn");
            }
            assert!(settled(State::Blocked, Manner::Calm).next_frame_in(size) > 0., "nor does its shake");
            let done = settled(State::Done, manner);
            assert!(done.next_frame_in(size) > 0., "drawn in Done: already smiling, nothing playing");
            let mut seen = settled(State::Working, manner);
            seen.set_state(State::Done);
            assert!(seen.gesturing() && seen.next_frame_in(size) == 0., "seen finishing: it plays");
            let finish = if manner == Manner::Calm { CALM_FINISH } else { CELEBRATION };
            assert_eq!(seen.reaction(), finish);
            seen.step(finish + 0.1);
            seen.step(0.);
            assert!(!seen.gesturing(), "and plays once: done after it");
            assert!(seen.next_frame_in(size) > 0., "then it rests till its next blink or glance");
        }
    }

    /// Up close a finish is three turns of the eyes and one spin, over in 2.6 s, with sparks. In a
    /// list it's one hop and one turn, within a second, and sparks only after long work.
    #[test]
    fn a_finish_is_short() {
        use std::f32::consts::TAU;
        for (manner, long, length, turns, spins, sparks) in
            [(Manner::Lively, false, 2.6, 3., 1., true), (Manner::Calm, false, 1., 1., 0., false), (Manner::Calm, true, 1.1, 1., 0., true)]
        {
            let mut m = settled(State::Idle, manner);
            m.worked_long(long);
            m.set_state(State::Done);
            let (mut turn, mut spin, mut lit, mut high) = (0f32, 0f32, false, 0f32);
            let mut t = 0.;
            while m.gesturing() {
                let pose = m.pose(size_of(manner));
                (turn, spin) = (turn.max(pose.turn.abs()), spin.max(pose.spin.abs()));
                lit |= pose.burst > 0.;
                high = high.min(pose.y);
                m.step(1. / 120.);
                t += 1. / 120.;
            }
            assert!(t <= length, "{manner:?}: {t} s");
            assert!((turn - turns * TAU).abs() < 0.1, "{manner:?}: {} turns", turn / TAU);
            assert!((spin - spins * TAU).abs() < 0.3, "{manner:?}: {} spins", spin / TAU);
            assert_eq!(lit, sparks);
            assert_eq!(high < -0.1, manner == Manner::Calm, "it hops in a list: {high}");
        }
    }

    /// A list of bots may be on screen all day: how many frames a minute each state asks for.
    #[test]
    fn a_calm_bot_draws_little() {
        for (state, most) in [(State::Idle, 400), (State::Working, 1200), (State::Thinking, 1200), (State::NeedsYou, 500),
            (State::Blocked, 1), (State::Asleep, 1), (State::Offline, 1), (State::Done, 400)] {
            let mut m = settled(state, Manner::Calm);
            let frames = run(&mut m, 40., 600., |_, _| {}) / 10;
            assert!(frames <= most, "{state:?}: {frames} frames a minute");
        }
    }

    /// A large face may be there all day too (a pinned one): it sways while something goes on, then
    /// stands still but for a blink or a glance, and is awake again as soon as something does.
    #[test]
    fn a_bot_up_close_with_nothing_to_do_comes_to_rest() {
        for (state, most) in [(State::Idle, 700), (State::NeedsYou, 700)] {
            let mut m = settled(state, Manner::Lively);
            assert!(run(&mut m, 52., 8., |_, _| {}) > 470, "{state:?} sways at first");
            run(&mut m, 52., 600., |_, _| {});
            let frames = run(&mut m, 52., 600., |_, _| {}) / 10;
            assert!(frames <= most, "{state:?}: {frames} frames a minute");
            m.stir();
            assert!(run(&mut m, 52., 8., |_, _| {}) > 470, "{state:?} is awake again");
        }
    }

    /// Someone who hasn't answered in ten minutes has seen it or is away: it hops no more, but
    /// still looks at them and blinks. One already waiting for an hour never starts hopping.
    #[test]
    fn a_bot_that_waits_on_you_stops_hopping_after_ten_minutes() {
        let mut m = settled(State::Working, Manner::Calm);
        m.set_state(State::NeedsYou);
        let (mut hops, mut blinks, mut up, mut shut) = (Vec::new(), Vec::new(), false, false);
        run(&mut m, 40., 1800., |m, t| {
            let pose = m.pose(40.);
            if pose.y < -0.07 && !up { hops.push(t) }
            if pose.open[0] < 0.3 && !shut { blinks.push(t) }
            (up, shut) = (pose.y < if up { -0.04 } else { -0.07 }, pose.open[0] < 0.3);
        });
        let within = |all: &[f32], from: f32, to: f32| all.iter().filter(|t| (from..to).contains(*t)).count();
        assert_eq!(within(&hops, 0., 2.), 2, "two hops as it starts to wait");
        assert!((5..=6).contains(&within(&hops, 2., 62.)), "every ten seconds at first: {hops:?}");
        assert!((15..=19).contains(&within(&hops, 62., HOPS_FOR)), "then every thirty");
        assert_eq!(within(&hops, HOPS_FOR + 1., 1800.), 0, "none after ten minutes");
        assert!(within(&blinks, HOPS_FOR, 1800.) > 40, "it still blinks at you");

        let mut m = settled(State::NeedsYou, Manner::Calm);
        m.held_for(3600.);
        run(&mut m, 40., 300., |m, _| assert!(m.pose(40.).y > -0.01, "an hour on, no hop"));
    }

    /// Pointed at, a calm face turns lively at once, and settles back as you leave.
    #[test]
    fn pointing_at_a_calm_face_wakes_it() {
        let woken = |state| {
            let mut m = settled(state, Manner::Calm);
            m.point(true);
            m
        };
        let mut working = woken(State::Working);
        run(&mut working, 40., 0.8, |_, _| {});
        assert!(working.pose(40.).turn > 1., "its eyes go round straight away");
        working.point(false);
        run(&mut working, 40., 2., |_, _| {});
        assert!((working.pose(40.).turn % std::f32::consts::TAU).abs() < 0.01, "the turn finishes");
        let rests = (0..240).any(|_| { working.step(1. / 60.); working.next_frame_in(40.) > 0. });
        assert!(rests, "and it's calm again");

        assert!(woken(State::Idle).gesturing(), "an idle one blinks");
        let mut thinking = woken(State::Thinking);
        run(&mut thinking, 40., 0.6, |_, _| {});
        assert!(thinking.pose(40.).glyph_amt > 0.95 && thinking.pose(40.).glyph == Glyph::Dots, "a thinking one turns into its dots");
        thinking.point(false);
        run(&mut thinking, 40., 1., |_, _| {});
        assert_eq!(thinking.pose(40.).glyph, Glyph::None, "and back into its face");
        assert_eq!(woken(State::Blocked).next_frame_in(40.), 0., "a blocked one shakes again");

        let mut waiting = woken(State::NeedsYou);
        let mut high = 0f32;
        run(&mut waiting, 40., 2., |m, _| high = high.min(m.pose(40.).y));
        assert!(high < -0.1, "one that waits on you hops");
        assert!(waiting.pose(40.).open[0] > 1.1 && !waiting.gesturing(), "once, and stays calm");
        assert_eq!(woken(State::Offline).next_frame_in(40.), f32::INFINITY, "one that can't be reached doesn't stir");
    }

    /// The states change under the pointer too: lively ones stay lively, one that needs you is calm.
    #[test]
    fn a_change_under_the_pointer_keeps_the_manner() {
        let mut m = settled(State::Idle, Manner::Calm);
        m.point(true);
        m.set_state(State::Thinking);
        assert_eq!(m.state_glyph(), Glyph::Dots);
        m.set_state(State::NeedsYou);
        run(&mut m, 40., 2., |_, _| {});
        assert!(m.pose(40.).open[0] > 1.1, "wide eyes on you");
        m.set_state(State::Thinking);
        m.point(false);
        assert_eq!(m.state_glyph(), Glyph::None);
    }

    /// At rest, an idle bot in a list needs no frame until its next one-shot, seconds away.
    #[test]
    fn an_idle_bot_needs_no_frames_between_its_one_shots() {
        let mut idle = settled(State::Idle, Manner::Calm);
        let mut rested = 0.;
        for _ in 0..400 {
            let wait = idle.next_frame_in(28.);
            if wait > 0. { rested += wait }
            idle.step(wait.max(1. / 60.));
        }
        assert!(idle.now() > 20. && rested / idle.now() > 0.7, "{rested} of {} s at rest", idle.now());
    }

    /// With Reduce Motion on: the still pose, no gesture, nothing scheduled; a change swaps poses,
    /// and pointing at it does nothing.
    #[test]
    fn reduced_motion_holds_still() {
        for manner in MANNERS {
            for &state in State::ALL {
                let mut motion = settled(State::Idle, manner);
                motion.set_reduced(true);
                assert!(motion.next_frame_in(28.).is_infinite());
                motion.set_state(state);
                motion.step(0.);
                assert!(!motion.gesturing() && motion.next_frame_in(28.).is_infinite());
                let still = format!("{:?}", motion.pose(28.));
                motion.point(true);
                motion.step(5.);
                assert!(!motion.gesturing() && motion.next_event_in().is_infinite());
                // (Its clocks run on; the pose drawn is `still`, which reads none of them.)
                let clocks = |pose: &str| pose.split(", ").filter(|field| !field.contains("_t:")).collect::<Vec<_>>().join(", ");
                assert_eq!(clocks(&format!("{:?}", motion.pose(28.))), clocks(&still), "{state:?}, {manner:?}");
                assert!(motion.pose(28.).still);
            }
        }
        let mut motion = settled(State::Idle, Manner::Lively);
        motion.set_reduced(true);
        motion.set_state(State::Thinking);
        assert_eq!(motion.pose(28.).glyph_amt, 1., "the symbol at once");
    }

    /// A one-shot never holds up the new state: Done's celebration cut by a change shows the new
    /// state's posture at once.
    #[test]
    fn a_new_state_never_waits_for_a_one_shot() {
        for manner in MANNERS {
            let mut motion = settled(State::Working, manner);
            motion.set_state(State::Done);
            motion.step(0.3);
            motion.set_state(State::NeedsYou);
            motion.step(0.6);
            let pose = motion.pose(28.);
            let eyes = if manner == Manner::Calm { pose.scale > 1.05 } else { pose.scale < 0.95 };
            assert!(eyes && pose.spin.abs() < 0.3, "{manner:?}: needs you's eyes, the flip turned back");
        }
    }

    /// Bots never move in step: their seeds differ, and so do their next one-shots.
    #[test]
    fn two_bots_never_blink_together() {
        let next = |id| Motion::settled_in(seed_of(id), "calm", State::Idle, Manner::Calm).next_event_in();
        assert_ne!(next("bot_a"), next("bot_b"));
    }

    /// Whatever happens to it, what's drawn next starts from what's drawn now.
    #[test]
    fn a_change_mid_gesture_keeps_the_visible_pose_at_every_size() {
        let same = |before: &Motion, changed: &Motion, size: f32, what: &str| {
            let (before, after) = (before.pose(size), changed.pose(size));
            for (a, b) in [(before.y, after.y), (before.sy, after.sy), (before.x, after.x), (before.lean, after.lean),
                (before.gx, after.gx), (before.gy, after.gy),
                (before.spin.sin(), after.spin.sin()), (before.turn.sin(), after.turn.sin()),
                (before.open[0], after.open[0]), (before.open[1], after.open[1]),
                (before.glyph_amt, after.glyph_amt), (before.burst, after.burst)] {
                assert!((a - b).abs() < 0.0001, "{what}, {size}pt: {a} to {b}");
            }
        };
        for &state in State::ALL {
            for &next in State::ALL {
                for (size, manner) in [(16., Manner::Calm), (40., Manner::Calm), (72., Manner::Lively)] {
                    let mut m = Motion::new(7, "bright", manner);
                    m.set_state(state);
                    for _ in 0..180 {
                        m.step(1. / 30.);
                        let mut changed = m.clone();
                        changed.set_state(next);
                        same(&m, &changed, size, &format!("{state:?} to {next:?} at {}s", m.now()));
                        let mut pointed = m.clone();
                        pointed.point(true);
                        same(&m, &pointed, size, &format!("{state:?} pointed at, {}s", m.now()));
                        for _ in 0..7 { pointed.step(1. / 30.) }
                        let mut left = pointed.clone();
                        left.point(false);
                        same(&pointed, &left, size, &format!("{state:?} left alone, {}s", m.now()));
                    }
                }
            }
        }
    }

    #[test]
    fn the_first_frame_after_a_long_rest_starts_the_glance() {
        let mut m = Motion::settled_in(42, "calm", State::Idle, Manner::Calm);
        let mut moved = false;
        for _ in 0..10 {
            let before = m.pose(28.).gx;
            m.step(m.next_frame_in(28.));
            // (It rests within a twentieth of a point of its place.)
            assert!((m.pose(28.).gx - before).abs() < 0.005, "the wait belongs to the previous pose");
            while m.next_frame_in(28.) == 0. {
                m.step(1. / 60.);
            }
            moved |= (m.pose(28.).gx - before).abs() > 0.04;
        }
        assert!(moved);
    }

    /// A small face draws nothing while it rests, so nothing may move in the meantime: what it
    /// wakes to is what was last drawn, whatever it wakes for. Between the frames of its breath
    /// it moves less than anyone can see.
    #[test]
    fn a_small_face_wakes_where_it_rested() {
        for &state in State::ALL {
            for size in [16., 28., 40., 44.] {
                let mut m = settled(state, Manner::Calm);
                for _ in 0..3_000 {
                    let wait = m.next_frame_in(size);
                    if wait.is_infinite() { break }
                    let before = m.pose(size);
                    m.step(if wait == 0. { 1. / 60. } else { wait });
                    if wait == 0. { continue }
                    let after = m.pose(size);
                    let r = crate::bot::paint::radius(size);
                    // The top of the head moves furthest: two radii above the foot it leans about.
                    let moved = r * ((after.x - before.x).abs() + (after.y - before.y).abs()
                        + 2. * (after.lean - before.lean).abs() + 2. * (after.sy - before.sy).abs());
                    assert!(moved < 0.25, "{state:?} at {size} pt jumped {moved:.2} pt as it woke after {wait:.1} s");
                }
            }
        }
    }

    /// Frames are for what can be seen: most of a glance's are gone, those between two of which
    /// nothing moved a twentieth of a point. What's on screen is what a face drawn at every frame
    /// it moves in shows, to within that, what a face at rest was off already, and one frame.
    #[test]
    fn a_face_is_drawn_only_when_it_has_moved_and_looks_the_same() {
        const TICK: f32 = 1. / 60.;
        for (state, manner, size, most) in [(State::Idle, Manner::Calm, 40., 190), (State::Done, Manner::Calm, 40., 190), (State::Idle, Manner::Lively, 68., 300)] {
            let (mut always, mut seldom) = (settled(state, manner), settled(state, manner));
            always.step(20.);
            seldom.step(20.);
            let (mut shown, mut due, mut frames, mut moved) = (seldom.pose(size), 0., 0, 0f32);
            let (mut would_show, mut every) = (always.pose(size), 0);
            for tick in 1..=20 * 60 * 60 {
                let before = always.pose(size);
                let moves = always.moves(size) || always.next_event_in() <= TICK;
                let now = tick as f32 * TICK;
                always.step(20. + now - always.now());
                if moves {
                    would_show = always.pose(size);
                    every += 1;
                }
                if now + 0.001 >= due {
                    seldom.step(20. + now - seldom.now());
                    shown = seldom.pose(size);
                    due = now + seldom.next_frame_in(size);
                    frames += 1;
                }
                let frame = always.pose(size).apart(&before, size);
                let off = would_show.apart(&shown, size);
                assert!(off <= 2.1 * UNSEEN + frame, "{state:?}, {size} pt: {off} pt off after {now} s");
                moved = moved.max(always.pose(size).gx - before.gx);
            }
            assert!(moved > 0.005, "it glances");
            assert!(frames / 20 <= most && frames < every * 4 / 5, "{state:?}, {size} pt: {} frames a minute, of {}", frames / 20, every / 20);
        }
    }

    /// What came due while nobody drew it isn't played as someone looks again: else every bot
    /// blinks at once as its window comes back.
    #[test]
    fn bots_do_not_blink_together_as_their_window_comes_back() {
        for state in [State::Idle, State::Working, State::Done] {
            for manner in MANNERS {
                let mut bots: Vec<_> = (0..20).map(|n| Motion::settled_in(n, "calm", state, manner)).collect();
                for bot in &mut bots {
                    bot.step(600.);
                    assert!(!bot.gestures.iter().any(|(g, _)| matches!(g, super::Gesture::Blink { .. })), "{state:?}, {manner:?}");
                }
                let blinks = |bot: &mut Motion| (0..60 * 40).any(|_| { bot.step(1. / 60.); bot.pose(40.).open.iter().any(|open| *open < 0.3) });
                assert!(bots.iter_mut().all(blinks), "and each does again before long");
            }
        }
    }
}
