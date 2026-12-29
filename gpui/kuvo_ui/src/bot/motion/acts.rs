//! How a face acts out what its bot is at: a movement and the expression it's made with, and the
//! short moments between them. The same everywhere a bot has a face, so that a sequence always means
//! one thing.
//!
//! A movement is written down as where the face stands `t` seconds into it, as parts of its round. What
//! a face shows follows it by springs: it goes from any picture of one into the next, from where it is.
//!
//! Units as in [`Motion`](super::Motion): the body's radius is 1; y grows downwards; angles are radians.

use std::f32::consts::{PI, TAU};

use super::{Glyph, Pose};

const DEGREE: f32 = PI / 180.;
/// How fast a face follows its movement (critically damped), and into or out of its three dots.
const FOLLOWS: f32 = 9.;
const FOLLOWS_DOTS: f32 = 12.;
/// How far over its slot's edge a face may go, in parts of the slot: beside words there's room.
const ROOM: f32 = 0.24;

macro_rules! stance {
    ($($(#[$note:meta])* $part:ident: $rest:expr,)*) => {
        /// Where a face stands: its body, and its eyes on it.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Stance { $($(#[$note])* pub $part: f32,)* }

        impl Stance {
            pub const REST: Stance = Stance { $($part: $rest,)* };

            const NOTHING: Stance = Stance { $($part: 0.,)* };

            /// The most any part of it is from 0.
            fn most(self) -> f32 {
                0f32$(.max(self.$part.abs()))*
            }

            fn with(self, other: Stance, each: impl Fn(f32, f32) -> f32) -> Stance {
                Stance { $($part: each(self.$part, other.$part),)* }
            }
        }
    };
}

stance! {
    x: 0.,
    y: 0.,
    /// About its middle.
    lean: 0.,
    /// Over 0 wider and lower.
    squash: 0.,
    scale: 1.,
    /// Whether its foot stays where it is as it's squashed (1), or its middle (0).
    ground: 1.,
    /// Its eyes round the body, and up and down on it.
    yaw: 0.,
    gaze: 0.,
    /// Both eyes about the body's middle.
    roll: 0.,
    /// Whether its eyes are where its shape has them by itself (1), or as said here (0).
    home: 0.,
    open: 1.,
    tall: 1.,
    wide: 1.,
    squint: 0.,
    /// Each eye about its own middle: over 0 the inner corners are lower.
    tilt: 0.,
    /// How the left eye differs from the right.
    left_wide: 1.,
    left_tall: 1.,
    left_tilt: 0.,
    left_down: 0.,
    /// The right eye shut by itself.
    wink: 0.,
    /// How far it's the three dots instead of a face.
    dots: 0.,
}

impl Stance {
    fn toward(self, to: Stance, k: f32) -> Stance {
        self.with(to, |a, b| a + (b - a) * k)
    }

    /// As it's painted, `clock` seconds into its life; `still`: its dots don't beat.
    pub fn pose(&self, clock: f32, still: bool) -> Pose {
        let face = 1. - self.dots;
        let squash = 1. + self.squash * face;
        let scale = 1. + (self.scale - 1.) * face;
        let (sx, sy) = (scale * squash, scale / squash);
        let (sin, cos) = (self.lean * face).sin_cos();
        let open = self.open.clamp(0., 1.);
        Pose {
            // (A pose leans about its foot, and squashes towards it.)
            x: self.x * face - 0.95 * sin,
            y: self.y * face - (1. - sy) * (1. - self.ground) - 0.95 * (1. - cos),
            lean: self.lean * face,
            sx: Some(sx),
            sy,
            turn: self.yaw,
            gx: 0.,
            gy: self.gaze,
            gaze_angle: self.roll,
            focused: 1. - self.home,
            open: [open, open * (1. - self.wink.clamp(0., 1.))],
            squint: self.squint,
            wide: [self.wide * self.left_wide, self.wide],
            tall: [self.tall * self.left_tall, self.tall],
            tilt: [self.tilt + self.left_tilt, self.tilt],
            down: [self.left_down, 0.],
            glyph: if self.dots > 0.001 { Glyph::Dots } else { Glyph::None },
            glyph_amt: self.dots.clamp(0., 1.),
            dots: 1.,
            glyph_t: clock,
            still,
            room: ROOM,
            ..Pose::rest()
        }
    }
}

/// 0 before `from`, 1 from `to` on, with a soft start and end.
fn ease(t: f32, from: f32, to: f32) -> f32 {
    let u = ((t - from) / (to - from)).clamp(0., 1.);
    u * u * u * (10. + u * (6. * u - 15.))
}

/// There from `peak` to `release`, and gone by `end`.
fn pulse(t: f32, [start, peak, release, end]: [f32; 4]) -> f32 {
    ease(t, start, peak) * (1. - ease(t, release, end))
}

fn settled(t: f32, rate: f32) -> f32 {
    let u = t.max(0.) * rate;
    1. - (1. + u) * (-u).exp()
}

/// The lids of a blink `at` so many seconds of every `every`, `long` in all.
fn lids(t: f32, at: f32, every: f32, long: f32) -> f32 {
    1. - pulse(t % every, [at - 0.36 * long, at, at + 0.09 * long, at + 0.64 * long])
}

/// How far up (over 0) its eyes are when it looks this many degrees up.
fn up(degrees: f32) -> f32 {
    -0.62 * (degrees * DEGREE).sin()
}

/// A shake of the head, `t` of its length into it.
fn shaken(t: f32) -> f32 {
    pulse(t, [0., 0.154, 0.154, 0.3]) - 0.87 * pulse(t, [0.195, 0.37, 0.37, 0.508]) + 0.51 * pulse(t, [0.366, 0.553, 0.553, 0.715])
        - 0.26 * pulse(t, [0.563, 0.748, 0.748, 0.95])
}

/// A tilt of the head to one side and back, `t` of its length into it.
fn tilted(t: f32) -> f32 {
    pulse(t, [0.1, 0.338, 0.638, 0.965]) - 0.107 * pulse(t, [0., 0.104, 0.104, 0.212]) - 0.05 * pulse(t, [0.771, 0.889, 0.889, 1.])
}

/// What its eyes say, over any movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expression {
    /// The movement's own.
    Own,
    Smile,
    Concern,
    Surprise,
    /// One eye wide.
    Curious,
    /// One eye narrowed.
    Unsure,
    Drowsy,
}

impl Expression {
    pub const ALL: [Expression; 7] =
        [Expression::Own, Expression::Smile, Expression::Concern, Expression::Surprise, Expression::Curious, Expression::Unsure, Expression::Drowsy];

    /// `stance` with this much of it.
    fn on(self, stance: Stance, k: f32) -> Stance {
        let all = match self {
            Expression::Own => return stance,
            Expression::Smile => Stance { squint: 0.62, tall: 0.92, gaze: -0.02, ..stance },
            Expression::Concern => Stance { tall: 0.42, wide: 1.2, tilt: -20. * DEGREE, gaze: 0.09, ..stance },
            Expression::Surprise => Stance { tall: 0.92, wide: 1.42, gaze: -0.04, ..stance },
            Expression::Curious => Stance { tall: 0.62, wide: 0.92, left_wide: 1.42, left_tall: 1.7, gaze: -0.1, roll: -5. * DEGREE, ..stance },
            Expression::Unsure => Stance { tall: 0.86, left_tall: 0.36, left_wide: 1.35, left_tilt: -14. * DEGREE, left_down: -0.1, gaze: 0.02, ..stance },
            Expression::Drowsy => Stance { tall: 0.3, wide: 1.3, gaze: 0.14, roll: 4. * DEGREE, ..stance },
        };
        stance.toward(all, k)
    }
}

/// What a face does for as long as something goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    /// Nothing: it stands as in a list.
    Rest,
    /// Its head goes from one side to the other, looking up.
    Think,
    /// Its eyes go along two lines, and back.
    Read,
    /// It looks to one side, then to the other.
    Search,
    /// It turns all the way round, again and again.
    Around,
    /// It nods into what it does, small eyes on it.
    Work,
    /// It leans back and breathes, and now and then looks up.
    Wait,
    /// It tilts its head once, and looks at you.
    Ask,
    /// It shakes its head once, and thinks.
    Again,
    /// Its eyes are shut.
    Shut,
    /// Three dots.
    Dots,
}

/// How long a tilt takes, and a shake.
const TILT: f32 = 1.08;
const SHAKE: f32 = 0.96;
/// When a face that asked you something blinks first, and how often then.
const ASKED_BLINK: (f32, f32) = (4.6, 7.4);
const BLINK: f32 = 0.16;

impl Movement {
    pub const ALL: [Movement; 11] = [
        Movement::Rest, Movement::Think, Movement::Read, Movement::Search, Movement::Around, Movement::Work, Movement::Wait, Movement::Ask, Movement::Again,
        Movement::Shut, Movement::Dots,
    ];

    /// Where it stands `t` seconds into it.
    fn at(self, t: f32) -> Stance {
        let rest = Stance::REST;
        match self {
            Movement::Rest => Stance { home: 1., squint: 0.06, ..rest },
            Movement::Think => {
                const ROUND: f32 = 5.6;
                let q = t % ROUND / ROUND;
                let looks = pulse(q, [0.31, 0.394, 0.675, 0.797]);
                let head = pulse(q, [0.325, 0.459, 0.691, 0.867]);
                let dip = pulse(q, [0.47, 0.61, 0.69, 0.755]);
                let breath = (1. - (TAU * (2. * q + 0.05)).cos()) / 2.;
                Stance {
                    x: -0.05 + 0.094 * head,
                    y: -0.036 * breath,
                    lean: (-6.2 + 13.4 * head) * 1.3 * DEGREE,
                    squash: -0.012 * breath,
                    ground: 0.,
                    yaw: (-21. + 40. * looks) * DEGREE,
                    gaze: up(24. + 3. * breath - 6. * dip),
                    roll: (-3. + 6. * looks) * DEGREE,
                    open: lids(t, 1.69, ROUND, 0.172).min(lids(t, 4.34, ROUND, 0.163)),
                    ..rest
                }
            }
            Movement::Read => {
                const ROUND: f32 = 6.2;
                let q = t % ROUND / ROUND;
                let one = 0.54 * ease(q, 0.085, 0.165) + 0.46 * ease(q, 0.241, 0.321) - ease(q, 0.376, 0.444);
                let two = 0.63 * ease(q, 0.524, 0.594) + 0.29 * ease(q, 0.684, 0.747) - 0.92 * ease(q, 0.809, 0.886);
                let drop = pulse(q, [0.38, 0.457, 0.783, 0.864]);
                let along = pulse(q, [0.109, 0.35, 0.36, 0.526]) + pulse(q, [0.53, 0.756, 0.8, 0.967]);
                Stance {
                    x: -0.032 + 0.075 * along,
                    y: 0.011 * drop,
                    lean: (-1.8 + 3.9 * along) * DEGREE,
                    squash: 0.047 + 0.022 * drop,
                    yaw: (-20. + 40. * (one + two)) * DEGREE,
                    gaze: up(-15. - 9. * drop),
                    tall: 0.47,
                    wide: 1.02,
                    open: lids(t, ROUND * 0.925, ROUND * 2., BLINK),
                    ..rest
                }
            }
            Movement::Search => {
                const ROUND: f32 = 6.4;
                let c = t % ROUND;
                let looks = pulse(c, [2.9, 3.12, 5.1, 5.42]) - pulse(c, [0.3, 0.52, 2.3, 2.62]);
                let (left, right) = (pulse(c, [0.4, 0.75, 2.35, 2.8]), pulse(c, [3., 3.35, 5.15, 5.6]));
                Stance {
                    x: 0.075 * (right - left),
                    y: -0.017 * (left + right),
                    lean: 5.5 * (right - left) * DEGREE,
                    squash: -0.015 * (left + right),
                    ground: 0.,
                    yaw: 40. * looks * DEGREE,
                    gaze: -0.03,
                    tall: 1.04,
                    open: lids(c, 2.75, ROUND, BLINK),
                    ..rest
                }
            }
            Movement::Around => {
                const ROUND: f32 = 4.8;
                let c = t % ROUND;
                Stance {
                    y: -0.02 * pulse(c, [0.6, 1.2, 1.8, 2.6]),
                    ground: 0.,
                    // (All the way round is where it was.)
                    yaw: TAU * settled(c - 0.7, 3.),
                    gaze: -0.03,
                    tall: 1.04,
                    open: lids(t, ROUND - 0.3, ROUND * 2., BLINK),
                    ..rest
                }
            }
            Movement::Work => {
                const ROUND: f32 = 2.8;
                let q = t % ROUND / 0.72;
                let dip = pulse(q, [0.083, 0.351, 0.412, 0.79]);
                let eyes = pulse(q, [0.016, 0.32, 0.37, 0.74]);
                let before = pulse(q, [0., 0.105, 0.105, 0.21]);
                let after = pulse(q, [0.611, 0.786, 0.786, 1.]);
                Stance {
                    x: 0.03,
                    y: 0.02,
                    lean: 4. * DEGREE,
                    squash: 0.02 + 0.114 * dip - 0.013 * before - 0.019 * after,
                    yaw: 7. * DEGREE,
                    gaze: 0.09 + 0.6 * up(4. * before - 22. * eyes + 3. * after),
                    tall: 0.42,
                    wide: 1.2,
                    tilt: 4. * DEGREE,
                    open: lids(t, ROUND * 0.8, ROUND * 3., BLINK),
                    ..rest
                }
            }
            Movement::Wait => {
                const ROUND: f32 = 8.8;
                let c = t % ROUND;
                let breath = (1. - (TAU * c / 4.4).cos()) / 2.;
                let looks = pulse(c, [5., 5.25, 6.9, 7.3]);
                Stance {
                    x: -0.04,
                    y: 0.01,
                    lean: (-22. + 9. * looks) * DEGREE,
                    squash: 0.05 - 0.045 * breath,
                    yaw: (-4. + 36. * looks) * DEGREE,
                    gaze: 0.06 - 0.07 * looks,
                    tall: 0.62 + 0.24 * looks,
                    open: lids(t, 3.2, ROUND, 0.34),
                    ..rest
                }
            }
            Movement::Ask => {
                let tilt = tilted(t / TILT);
                let open = if t < 3. { 1. } else { lids(t, ASKED_BLINK.0, ASKED_BLINK.1, BLINK) };
                Stance { x: 0.104 * tilt, y: 0.018 * tilt, lean: 13. * tilt * DEGREE, squash: 0.021 * tilt, scale: 1.05, gaze: -0.05, tall: 1.12, wide: 1.08, open, ..rest }
            }
            Movement::Again => {
                let q = t / SHAKE;
                let body = shaken(q);
                let shakes = Expression::Concern.on(Stance { x: 0.082 * body, lean: 5.25 * body * DEGREE, yaw: 19. * shaken(q + leads(q)) * DEGREE, ..rest }, 1.);
                shakes.toward(Movement::Think.at((t - SHAKE).max(0.)), ease(t, 0.85, 1.25))
            }
            Movement::Shut => Stance { y: 0.02, squash: 0.03, gaze: 0.1, tall: 0.13, wide: 1.35, ..rest },
            Movement::Dots => Stance { dots: 1., ..rest },
        }
    }

    /// The one picture of it where nothing may move.
    fn picture(self) -> f32 {
        match self {
            Movement::Rest | Movement::Shut | Movement::Dots => 0.,
            Movement::Think => 0.6,
            Movement::Read => 1.5,
            Movement::Search => 1.6,
            Movement::Around => 0.,
            Movement::Work => 0.27,
            Movement::Wait => 2.,
            Movement::Ask => 3.,
            Movement::Again => 0.2,
        }
    }

    /// How long until it moves, `t` seconds into it: none if it doesn't again.
    fn wait(self, t: f32) -> Option<f32> {
        match self {
            Movement::Rest | Movement::Shut => None,
            Movement::Ask if t > TILT => {
                let (at, every) = ASKED_BLINK;
                let c = t % every;
                let (shuts, opens) = (at - 0.36 * BLINK, at + 0.64 * BLINK + 0.07);
                Some(if c < shuts { shuts - c } else if c < opens { 0. } else { every - c + shuts })
            }
            _ => Some(0.),
        }
    }
}

/// The eyes are a little ahead of the head as it's shaken.
fn leads(q: f32) -> f32 {
    0.023 * (PI * q.min(1.)).sin()
}

/// What a face does once, over what it's at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// Your message lands: it starts, and nods.
    Heard,
    /// You press Stop: it starts a little.
    Stopped,
    /// It wakes by itself.
    Wakes,
    /// It failed again and again, or its model doesn't answer.
    Failed,
    /// It's done; and done after long.
    Done,
    DoneAtLast,
    /// It's new here.
    Arrives,
    /// You press it.
    Pressed,
}

impl Moment {
    pub const ALL: [Moment; 8] =
        [Moment::Heard, Moment::Stopped, Moment::Wakes, Moment::Failed, Moment::Done, Moment::DoneAtLast, Moment::Arrives, Moment::Pressed];

    /// How long it takes (s).
    pub fn length(self) -> f32 {
        match self {
            Moment::Heard => 1.1,
            Moment::Stopped => 0.65,
            Moment::Wakes => 2.6,
            Moment::Failed => 1.13,
            Moment::Done => 1.5,
            Moment::DoneAtLast => 1.6,
            Moment::Arrives => 1.7,
            Moment::Pressed => 0.6,
        }
    }

    /// Where a face that would stand as `under` stands `t` seconds into it.
    fn on(self, under: Stance, t: f32) -> Stance {
        let q = t / self.length();
        if q >= 1. {
            return under;
        }
        match self {
            Moment::Heard => {
                const STARTS: f32 = 0.6;
                let nod = pulse(t, [0.58, 0.76, 0.8, 1.08]);
                let from = starts(under, t / STARTS);
                Stance { gaze: from.gaze + 0.2 * nod, y: from.y + 0.045 * nod, squash: from.squash + 0.05 * nod, lean: from.lean + 2. * nod * DEGREE, ..from }
            }
            Moment::Stopped => under.toward(starts(under, q), 0.55),
            Moment::Wakes => {
                let folds = pulse(q, [0., 0.135, 0.135, 0.311]);
                let stretches = pulse(q, [0.148, 0.442, 0.572, 0.827]);
                let bends = pulse(q, [0.307, 0.583, 0.616, 0.88]);
                let lands = pulse(q, [0.677, 0.814, 0.82, 1.]);
                let shut = pulse(q, [0.037, 0.213, 0.627, 0.825]);
                let from = Expression::Drowsy.on(under, 1. - ease(q, 0.72, 1.));
                Stance {
                    x: from.x - 0.084 * bends,
                    lean: from.lean + (2.3 * folds - 8.6 * bends + 1.8 * lands) * DEGREE,
                    squash: from.squash + 0.071 * folds - 0.124 * stretches + 0.043 * lands,
                    gaze: from.gaze - 0.26 * shut,
                    tall: from.tall + (0.14 - from.tall) * shut,
                    wide: from.wide + (1.4 - from.wide) * shut,
                    ground: 1.,
                    ..from
                }
            }
            Moment::Failed => {
                let k = pulse(q, [0., 0.14, 0.77, 1.]);
                let from = Expression::Concern.on(under.toward(Stance::REST, k), k);
                let body = shaken(q);
                Stance {
                    x: from.x + 0.082 * body,
                    lean: from.lean + 5.25 * body * DEGREE,
                    yaw: from.yaw + 19. * shaken(q + leads(q)) * DEGREE,
                    squash: from.squash + 0.024 * k,
                    ..from
                }
            }
            Moment::Done => {
                let k = pulse(q, [0., 0.2, 0.72, 1.]);
                let rise = (PI * (t / 0.6).min(1.)).sin();
                let from = Expression::Smile.on(under.toward(Stance { ground: 0., ..Stance::REST }, k), k);
                Stance { y: from.y - 0.05 * rise, squash: from.squash - 0.045 * rise, ..from }
            }
            Moment::DoneAtLast => {
                let arch = |u: f32| if (0. ..1.).contains(&u) { (PI * u).sin() } else { 0. };
                let air = arch((t - 0.1) / 0.42);
                let round = ((t - 0.06) / 0.6).clamp(0., 1.);
                let k = ease(t, 0., 0.1) * (1. - ease(t, 1.3, 1.6));
                let from = Expression::Smile.on(under.toward(Stance::REST, k), pulse(t, [0.35, 0.7, 1.3, 1.6]));
                Stance {
                    y: from.y - 0.2 * air,
                    squash: from.squash - 0.025 * air + 0.035 * arch(t / 0.1) + 0.03 * arch((t - 0.52) / 0.25),
                    // (All the way round is where it was.)
                    yaw: from.yaw + if round < 1. { TAU * round * round * (3. - 2. * round) } else { 0. },
                    ground: 1.,
                    ..from
                }
            }
            Moment::Arrives => {
                let out = pulse(q, [0.235, 0.501, 0.659, 0.98]);
                let hides = 1. - ease(q, 0.12, 0.42);
                Stance {
                    x: under.x - 1.5 * hides + 0.179 * out,
                    y: under.y + 0.1 * hides - 0.053 * out,
                    lean: under.lean + (9.4 * out - 9. * hides) * DEGREE,
                    yaw: under.yaw + 25. * pulse(q, [0.169, 0.335, 0.692, 0.916]) * DEGREE,
                    gaze: under.gaze - 0.12 * out,
                    scale: under.scale * (1. - 0.3 * hides),
                    open: under.open.min(ease(q, 0.2, 0.32)),
                    ..under
                }
            }
            Moment::Pressed => {
                let tips = pulse(q, [0.008, 0.339, 0.466, 0.973]);
                Stance { wink: pulse(q, [0.063, 0.263, 0.45, 0.76]), x: under.x + 0.018 * tips, lean: under.lean + 3.6 * tips * DEGREE, ..under }
            }
        }
    }
}

/// A start: back and up a little, its eyes wide; `q` of its length into it.
fn starts(under: Stance, q: f32) -> Stance {
    if q >= 1. {
        return under;
    }
    let folds = pulse(q, [0., 0.077, 0.077, 0.163]);
    let back = pulse(q, [0.048, 0.232, 0.406, 0.877]);
    let wide = pulse(q, [0.012, 0.158, 0.6, 0.961]);
    let lands = pulse(q, [0.64, 0.81, 0.81, 1.]);
    let from = Expression::Surprise.on(under.toward(Stance::REST, wide), wide);
    Stance {
        x: from.x - 0.1 * back + 0.015 * lands,
        y: from.y - 0.15 * back + 0.014 * folds + 0.027 * lands,
        lean: from.lean + (1.1 * lands - 7.8 * back) * DEGREE,
        squash: from.squash + 0.02 * folds - 0.049 * back + 0.024 * lands,
        scale: from.scale - 0.05 * back,
        ..from
    }
}

/// What a face has its eyes on for as long as that goes on, over what it's at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Attention {
    /// You, as you write to it.
    Listen,
    /// Whoever writes beside it.
    Aside,
    /// What went wrong.
    Worry,
    /// The pointer on it: how far from its middle that is, in parts of its half (-1 to 1).
    Pointer { across: f32, down: f32 },
}

impl Attention {
    pub const ALL: [Attention; 4] = [Attention::Listen, Attention::Aside, Attention::Worry, Attention::Pointer { across: 1., down: -1. }];

    /// How long it takes to turn there, and back (s).
    fn turns(self) -> f32 {
        match self {
            Attention::Listen => 0.45,
            Attention::Aside | Attention::Worry => 0.4,
            Attention::Pointer { .. } => 0.25,
        }
    }

    fn on(self, under: Stance, k: f32) -> Stance {
        match self {
            Attention::Listen => {
                let to = Stance { x: 0.05, y: 0.08, lean: 7. * DEGREE, scale: 1.03, tall: 1.1, wide: 1.06, gaze: 0.16, yaw: 14. * DEGREE, ground: 0., ..Stance::REST };
                under.toward(to, k)
            }
            Attention::Aside => {
                Stance { x: under.x + 0.02 * k, lean: under.lean + 4. * k * DEGREE, yaw: under.yaw + 16. * k * DEGREE, gaze: under.gaze + 0.22 * k, ..under }
            }
            Attention::Pointer { across, down } => Stance { yaw: under.yaw + 15. * across * k * DEGREE, gaze: under.gaze - 0.16 * down * k, ..under },
            Attention::Worry => Expression::Concern.on(under.toward(Stance { squash: 0.03, ..Stance::REST }, k), k),
        }
    }
}

/// One face, acting: tell it what it's [`at`](Self::act), [`step`](Self::step) it as time passes, and
/// paint its [`pose`](Self::pose).
#[derive(Clone, Debug)]
pub struct Actor {
    movement: Movement,
    expression: Expression,
    /// How long it's been at that (s), and how long it has lived.
    t: f32,
    clock: f32,
    moment: Option<(Moment, f32)>,
    attention: Option<Attention>,
    /// How far it has turned there.
    turned: f32,
    /// How far what it shows still is from where it's to stand, how fast that closes, and by which
    /// spring.
    off: Stance,
    speed: Stance,
    follows: f32,
}

impl Actor {
    pub fn new(movement: Movement, expression: Expression) -> Self {
        Actor {
            movement,
            expression,
            t: 0.,
            clock: 0.,
            moment: None,
            attention: None,
            turned: 0.,
            off: Stance::NOTHING,
            speed: Stance::NOTHING,
            follows: FOLLOWS,
        }
    }

    /// So many seconds into it already: several beside each other never move in step.
    pub fn ahead(mut self, seconds: f32) -> Self {
        self.t = seconds;
        self.clock = seconds;
        self
    }

    /// Where it's to stand.
    fn stands(&self) -> Stance {
        let at = self.expression.on(self.movement.at(self.t), 1.);
        let at = self.attention.map_or(at, |attention| attention.on(at, ease(self.turned, 0., 1.)));
        self.moment.map_or(at, |(moment, t)| moment.on(at, t))
    }

    pub fn stance(&self) -> Stance {
        self.stands().with(self.off, |to, off| to + off)
    }

    /// Changes what it does, from where it is and as fast as it moves.
    fn change(&mut self, change: impl FnOnce(&mut Self)) {
        const SOON: f32 = 1. / 240.;
        let speed = |actor: &Self| {
            let mut then = actor.clone();
            then.run(SOON);
            then.stance().with(actor.stance(), |then, now| (then - now) / SOON)
        };
        let (was, moved) = (self.stance(), speed(self));
        change(self);
        (self.off, self.speed) = (Stance::NOTHING, Stance::NOTHING);
        self.speed = moved.with(speed(self), |was, now| was - now);
        self.off = was.with(self.stands(), |was, now| was - now);
        // (Round the body the shorter way.)
        self.off.yaw = (self.off.yaw + PI).rem_euclid(TAU) - PI;
    }

    /// What it's at from now on.
    pub fn act(&mut self, movement: Movement, expression: Expression) {
        if (self.movement, self.expression) == (movement, expression) {
            return;
        }
        let dots = [self.movement, movement].contains(&Movement::Dots);
        self.change(|actor| {
            // (Another expression doesn't begin a movement anew.)
            if actor.movement != movement {
                actor.t = 0.;
            }
            (actor.movement, actor.expression) = (movement, expression);
        });
        self.follows = if dots { FOLLOWS_DOTS } else { FOLLOWS };
    }

    /// Does this once.
    pub fn play(&mut self, moment: Moment) {
        self.change(|actor| actor.moment = Some((moment, 0.)));
        if moment == Moment::Arrives {
            // (It comes from outside: there's no place it was in before.)
            (self.off, self.speed) = (Stance::NOTHING, Stance::NOTHING);
        }
        self.follows = FOLLOWS;
    }

    /// Turns to this, or back to what it's at.
    pub fn attend(&mut self, attention: Option<Attention>) {
        if self.attention != attention {
            // (The pointer only moved on: it has turned to it already.)
            let turned = match (self.attention, attention) {
                (Some(Attention::Pointer { .. }), Some(Attention::Pointer { .. })) => self.turned,
                _ => 0.,
            };
            self.change(|actor| (actor.attention, actor.turned) = (attention, turned));
            self.follows = FOLLOWS;
        }
    }

    fn run(&mut self, dt: f32) {
        self.t += dt;
        self.clock += dt;
        if let Some(attention) = self.attention {
            self.turned = (self.turned + dt / attention.turns()).min(1.);
        }
        if let Some((moment, t)) = &mut self.moment {
            *t += dt;
            if *t >= moment.length() {
                self.moment = None;
            }
        }
        // A critically damped spring, exactly.
        let (w, e) = (self.follows, (-self.follows * dt).exp());
        let (off, speed) = (self.off, self.speed);
        self.off = off.with(speed, |x, v| (x + (v + w * x) * dt) * e);
        self.speed = off.with(speed, |x, v| (v - (v + w * x) * w * dt) * e);
    }

    pub fn step(&mut self, dt: f32) {
        self.run(dt.max(0.));
        if !self.follows_on() {
            (self.off, self.speed) = (Stance::NOTHING, Stance::NOTHING);
        }
    }

    /// Whether it's still on its way to where it's to stand.
    fn follows_on(&self) -> bool {
        self.off.most() > 0.002 || self.speed.most() > 0.02
    }

    /// How long until it needs another picture (s): 0 while it moves, none if it's still for good.
    pub fn wait(&self) -> Option<f32> {
        if self.moment.is_some() || self.follows_on() || self.attention.is_some() && self.turned < 1. {
            return Some(0.);
        }
        self.movement.wait(self.t)
    }

    /// As it's painted now.
    pub fn pose(&self) -> Pose {
        self.stance().pose(self.clock, false)
    }

    /// The one picture of what it's at, for someone who wants nothing to move.
    pub fn picture(&self) -> Pose {
        let at = self.expression.on(self.movement.at(self.movement.picture()), 1.);
        self.attention.map_or(at, |attention| attention.on(at, 1.)).pose(0.35, true)
    }

    pub fn clock(&self) -> f32 {
        self.clock
    }

    /// What it does once now, and what it has its eyes on.
    pub fn doing(&self) -> (Option<Moment>, Option<Attention>) {
        (self.moment.map(|(moment, _)| moment), self.attention)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1. / 60.;

    fn apart(a: Stance, b: Stance) -> f32 {
        let apart = a.with(b, |a, b| a - b).most();
        assert!(apart.is_finite());
        apart
    }

    /// Runs it, and says how far it went in the frame it went furthest, its lids aside. (Eyes all the
    /// way round are where they were.)
    fn run(actor: &mut Actor, seconds: f32) -> f32 {
        let mut most = 0f32;
        for _ in 0..(seconds / FRAME).round() as usize {
            let was = actor.stance();
            actor.step(FRAME);
            let mut now = actor.stance();
            now.yaw = was.yaw + (now.yaw - was.yaw + PI).rem_euclid(TAU) - PI;
            now.open = was.open;
            most = most.max(apart(was, now));
        }
        most
    }

    /// From any movement into any other, at any time and in the middle of a change: no jump.
    #[test]
    fn whatever_it_does_next_begins_where_it_is() {
        for from in Movement::ALL {
            for to in Movement::ALL {
                for into in [0.1, 1.3] {
                    let mut actor = Actor::new(from, Expression::Own);
                    run(&mut actor, into);
                    let was = actor.stance();
                    actor.act(to, Expression::Unsure);
                    let mut now = actor.stance();
                    now.yaw = was.yaw + (now.yaw - was.yaw + PI).rem_euclid(TAU) - PI;
                    assert!(apart(was, now) < 1e-4, "{from:?} to {to:?}");
                    let most = run(&mut actor, 0.1).max({
                        actor.act(from, Expression::Own);
                        run(&mut actor, 1.)
                    });
                    assert!(most < 0.24, "{from:?} to {to:?}: {most}");
                }
            }
        }
    }

    #[test]
    fn a_moment_plays_once_and_leaves_what_it_was_at() {
        for moment in Moment::ALL {
            for movement in Movement::ALL {
                let (mut actor, mut plain) = (Actor::new(movement, Expression::Own), Actor::new(movement, Expression::Own));
                actor.play(moment);
                assert_eq!(actor.wait(), Some(0.));
                let seconds = moment.length() + 1.5;
                run(&mut actor, seconds);
                run(&mut plain, seconds);
                assert!(actor.moment.is_none() && apart(actor.stance(), plain.stance()) < 0.01, "{moment:?} over {movement:?}");
            }
        }
    }

    #[test]
    fn it_turns_to_what_it_attends_to_and_back() {
        for attention in Attention::ALL {
            let mut actor = Actor::new(Movement::Rest, Expression::Own);
            actor.attend(Some(attention));
            run(&mut actor, 2.);
            assert!(apart(actor.stance(), Movement::Rest.at(0.)) > 0.05, "{attention:?}");
            assert_eq!(actor.wait(), None, "and stays, still");
            actor.attend(None);
            run(&mut actor, 2.);
            assert_eq!((actor.stance(), actor.wait()), (Movement::Rest.at(0.), None));
        }
    }

    /// One that waits for you is still but for a blink, and one nobody hears altogether.
    #[test]
    fn a_still_one_needs_no_picture() {
        for (movement, most) in [(Movement::Shut, 0), (Movement::Rest, 0), (Movement::Ask, 9 * 18)] {
            let mut actor = Actor::new(Movement::Work, Expression::Own);
            actor.act(movement, Expression::Own);
            run(&mut actor, 3.);
            let moves = (0..3_600).filter(|_| { let was = actor.stance(); let wait = actor.wait(); actor.step(FRAME); let moved = apart(was, actor.stance()) > 1e-3; assert!(!moved || wait.is_some_and(|wait| wait <= FRAME), "{movement:?}"); wait.is_some_and(|wait| wait <= 0.) }).count();
            assert!(moves <= most, "{movement:?}: {moves}");
        }
    }

    #[test]
    fn every_movement_goes_round_without_a_jump() {
        for movement in Movement::ALL {
            for expression in Expression::ALL {
                let mut actor = Actor::new(movement, expression);
                let most = run(&mut actor, 40.);
                assert!(most < 0.24, "{movement:?} {expression:?}: {most}");
            }
        }
    }
}
