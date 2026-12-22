//! The mark beside the working line: a bot's own body, turned into a sign of what it's doing. Two
//! eyes mean it's turned to you; a shape without them means it's busy.
//!
//! A mark is one body, two small pieces of it and a hole. Every kind only says where those rest, so
//! any kind turns into any other, halfway through a change too: their springs get new targets.
//! Which kind goes with which work is the box's (`activity.mark`); this only draws it.

use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

use gpui::{Bounds, Hsla, PathBuilder, Pixels, Point, Window, point, px};

use super::look::{Shape, body};
use super::motion::{Pose, Spring};
use super::paint::{eyes, radius};
use crate::theme::BotTone;

/// What the work looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MarkKind {
    /// In its head: three small copies of the body, taking turns.
    #[default]
    Think,
    /// Taking something in: one big eye, reading from side to side.
    Look,
    /// Making something: a pen that leaves a line.
    Make,
    /// Someone else's turn: a small piece of it circles.
    Other,
    /// It waits on you: its face, looking at you.
    You,
    /// No one can say: grey, eyes shut, still.
    Unknown,
}

impl MarkKind {
    pub const ALL: [MarkKind; 6] = [MarkKind::Think, MarkKind::Look, MarkKind::Make, MarkKind::Other, MarkKind::You, MarkKind::Unknown];

    /// The kind the box names: a word this doesn't know is work of some kind, never a face.
    pub fn of(name: &str) -> MarkKind {
        match name {
            "look" => MarkKind::Look,
            "make" => MarkKind::Make,
            "other" => MarkKind::Other,
            "you" => MarkKind::You,
            "none" => MarkKind::Unknown,
            _ => MarkKind::Think,
        }
    }

    fn is_face(self) -> bool {
        matches!(self, MarkKind::You | MarkKind::Unknown)
    }
}

/// Points on every outline, from the top, clockwise, so any one turns into any other.
const N: usize = 120;
/// How long the pen's wave is, in radii.
const WAVE: f32 = TAU / 0.68;
/// Between two frames of a loop: slow enough that this reads as smooth at 18 pt.
const LOOP_FRAME: f32 = 1. / 24.;
/// How long a change of kind takes to come to rest, at most (s).
const CHANGE: f32 = 0.9;
/// A mark that waits on you hops for this long (s), then only looks at you.
const HOPS_FOR: f32 = 601.;
/// Where every loop comes back to its start at once (s).
const ROUND: f32 = 5202.;

type P = (f32, f32);

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// `n` points at equal distances round `poly`, from its first.
fn sample(poly: &[P], n: usize) -> Vec<P> {
    let mut along = Vec::with_capacity(poly.len() + 1);
    along.push(0f32);
    for (i, a) in poly.iter().enumerate() {
        let b = poly[(i + 1) % poly.len()];
        along.push(along[i] + (b.0 - a.0).hypot(b.1 - a.1));
    }
    let total = along[poly.len()];
    let mut i = 0;
    (0..n)
        .map(|k| {
            let at = k as f32 * total / n as f32;
            while i + 1 < poly.len() && along[i + 1] < at {
                i += 1;
            }
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let t = (at - along[i]) / (along[i + 1] - along[i]).max(1e-6);
            (lerp(a.0, b.0, t), lerp(a.1, b.1, t))
        })
        .collect()
}

/// A body, as a mark uses it.
struct Body {
    out: Vec<P>,
    /// It with one end drawn out to a point, like a pen's.
    nib: Vec<P>,
    /// Its visual middle, where its one round eye sits, and how big that is.
    hub: P,
    eye: f32,
}

impl Body {
    fn of(shape: Shape) -> &'static Body {
        static BODIES: OnceLock<[Body; 8]> = OnceLock::new();
        &BODIES.get_or_init(|| Shape::ALL.map(Body::make))[shape as usize]
    }

    fn make(shape: Shape) -> Body {
        let mut points = shape.outline().to_vec();
        let n = points.len();
        let (mut area, mut cx, mut cy) = (0f32, 0f32, 0f32);
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % n];
            let w = a.0 * b.1 - b.0 * a.1;
            area += w;
            cx += (a.0 + b.0) * w;
            cy += (a.1 + b.1) * w;
        }
        let hub = (cx / 3. / area, cy / 3. / area);
        // From straight above the middle.
        let off = |p: &P| (p.0 - hub.0).atan2(-(p.1 - hub.1)).abs();
        let top = (0..n).min_by(|a, b| off(&points[*a]).total_cmp(&off(&points[*b]))).unwrap_or(0);
        points.rotate_left(top);
        let near = points.iter().map(|p| (p.0 - hub.0).hypot(p.1 - hub.1)).fold(f32::MAX, f32::min);
        Body { out: sample(&points, N), nib: sample(&nib(&points, hub.0), N), hub, eye: (near - 0.16).min(0.6) }
    }
}

/// `points` with straight sides from its two outermost points to a rounded tip below the middle.
fn nib(points: &[P], mx: f32) -> Vec<P> {
    let n = points.len();
    let (tip_y, r) = (1.5f32, 0.12f32);
    let angle = |p: &P| (p.0 - mx).atan2(tip_y - p.1);
    let (mut right, mut left) = (0, 0);
    for (i, p) in points.iter().enumerate() {
        if angle(p) > angle(&points[right]) {
            right = i;
        }
        if angle(p) < angle(&points[left]) {
            left = i;
        }
    }
    let tip = (0..=8).map(|i| {
        let (s, c) = (i as f32 * PI / 8.).sin_cos();
        (mx + r * c, tip_y - r + r * s)
    });
    // Over the top from its left side to its right, then the tip, kept starting at the top.
    let mut over = Vec::new();
    let mut from_top = None;
    let mut i = left;
    loop {
        if i == 0 {
            from_top = Some(over.len());
        }
        over.push(points[i]);
        if i == right {
            break;
        }
        i = (i + 1) % n;
    }
    match from_top {
        Some(at) => over[at..].iter().copied().chain(tip).chain(over[..at].iter().copied()).collect(),
        None => over.into_iter().chain(tip).collect(),
    }
}

/// A bar with round ends, `w` and `h` its half sizes, from the top, clockwise.
fn bar(w: f32, h: f32) -> Vec<P> {
    let r = w.min(h);
    let mut points = vec![(0., -h)];
    for (cx, cy, from) in [(w - r, -h + r, -PI / 2.), (w - r, h - r, 0.), (-w + r, h - r, PI / 2.), (-w + r, -h + r, PI)] {
        for i in 0..=12 {
            let (s, c) = (from + i as f32 * PI / 24.).sin_cos();
            let p = (cx + r * c, cy + r * s);
            if points.last().is_none_or(|q: &P| (p.0 - q.0).hypot(p.1 - q.1) > 1e-6) {
                points.push(p);
            }
        }
    }
    sample(&points, N)
}

/// Where a piece rests: its middle, size, how much of a bar it is and that bar's half sizes, its
/// turn, how opaque it is, how much of a pen, and how strongly it waves.
#[derive(Clone, Copy, Debug, Default)]
struct Rest {
    x: f32,
    y: f32,
    s: f32,
    bar: f32,
    w: f32,
    h: f32,
    rot: f32,
    a: f32,
    nib: f32,
    wave: f32,
}

const fn piece(x: f32, y: f32, s: f32, size: f32) -> Rest {
    Rest { x, y, s, bar: 0., w: size, h: size, rot: 0., a: 1., nib: 0., wave: 0. }
}

/// Where the body and its two pieces rest in a kind, and how hollow the body is.
fn rest(kind: MarkKind, body: &Body) -> ([Rest; 3], f32) {
    match kind {
        MarkKind::You | MarkKind::Unknown => ([piece(0., 0., 1., 0.3), piece(0., 0., 0.1, 0.1), piece(0., 0., 0.1, 0.1)], 0.),
        MarkKind::Think => ([piece(0., 0., 0.27, 0.27), piece(-0.69, 0., 0.27, 0.27), piece(0.69, 0., 0.27, 0.27)], 0.),
        MarkKind::Look => {
            let pupil = Rest { bar: 1., ..piece(body.hub.0 + body.eye * 0.3, body.hub.1 + body.eye * 0.12, 0.3, body.eye * 0.54) };
            ([piece(0., 0., 1., 0.3), pupil, piece(0., 0., 0.02, 0.1)], 1.)
        }
        MarkKind::Make => {
            let pen = Rest { rot: 0.44, nib: 1., ..piece(0.35, -0.115, 0.56, 0.3) };
            let line = Rest { bar: 1., w: 0.48, h: 0.105, wave: 0.12, ..piece(-0.45, 0.7, 0.3, 0.1) };
            ([pen, line, piece(0.1, 0.2, 0.02, 0.1)], 0.)
        }
        MarkKind::Other => ([piece(0.1, 0.12, 0.58, 0.3), piece(-0.7, -0.62, 0.28, 0.2), piece(0., 0., 0.02, 0.1)], 0.),
    }
}

/// A piece on its springs.
#[derive(Clone, Debug)]
struct Piece([Spring; 10]);

impl Piece {
    fn new() -> Piece {
        Piece(std::array::from_fn(|_| Spring::new(0., 19., 0.92)))
    }

    fn aim(&mut self, to: Rest) {
        let Rest { x, y, s, bar, w, h, rot, a, nib, wave } = to;
        for (spring, to) in self.0.iter_mut().zip([x, y, s, bar, w, h, rot, a, nib, wave]) {
            spring.target = to;
        }
    }

    fn now(&self) -> Rest {
        let [x, y, s, bar, w, h, rot, a, nib, wave] = std::array::from_fn(|i| self.0[i].x);
        Rest { x, y, s, bar, w, h, rot, a, nib, wave }
    }
}

/// A mark, moving: [`Self::set`] what it's doing, [`Self::step`] it as time passes, [`Self::paint`].
#[derive(Clone, Debug)]
pub struct Mark {
    shape: Shape,
    kind: MarkKind,
    /// The body, then its two pieces.
    pieces: [Piece; 3],
    hole: Spring,
    /// The eyes: how much of them is there, how far they're turned round the head, how open.
    eyes: Spring,
    turn: Spring,
    open: Spring,
    color: Spring,
    /// How strongly each kind's loop runs.
    loops: [Spring; 6],
    /// Where each kind's loop is (s): it goes on where it was if it comes back before it faded.
    clocks: [f32; 6],
    t: f32,
    changed: f32,
    reduced: bool,
}

/// A filled outline of a mark, in its body's units (radius 1, y down).
struct Filled {
    outline: Vec<P>,
    hole: Option<Vec<P>>,
    ink: Ink,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    Body(f32),
    Eye,
}

impl Mark {
    /// At rest in `kind`.
    pub fn new(shape: Shape, kind: MarkKind) -> Mark {
        let mut mark = Mark {
            shape,
            kind,
            pieces: std::array::from_fn(|_| Piece::new()),
            hole: Spring::new(0., 19., 1.),
            eyes: Spring::new(1., 20., 1.),
            turn: Spring::new(0., 13., 1.),
            open: Spring::new(1., 14., 1.),
            color: Spring::new(1., 9., 1.),
            loops: std::array::from_fn(|_| Spring::new(0., 12., 1.)),
            clocks: [0.; 6],
            t: 0.,
            // (Settled: it doesn't hop as if it had just come to this.)
            changed: -HOPS_FOR,
            reduced: false,
        };
        mark.aim();
        mark.snap();
        mark
    }

    pub fn kind(&self) -> MarkKind {
        self.kind
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// The system asks for less motion: it changes at once and nothing loops.
    pub fn set_reduced(&mut self, reduced: bool) {
        if self.reduced != reduced {
            self.reduced = reduced;
            if reduced {
                self.snap();
            }
        }
    }

    fn springs(&mut self) -> impl Iterator<Item = &mut Spring> {
        let own = [&mut self.hole, &mut self.eyes, &mut self.turn, &mut self.open, &mut self.color];
        self.pieces.iter_mut().flat_map(|piece| piece.0.iter_mut()).chain(own).chain(self.loops.iter_mut())
    }

    fn snap(&mut self) {
        self.springs().for_each(Spring::snap);
    }

    fn aim(&mut self) {
        let (at, hole) = rest(self.kind, Body::of(self.shape));
        for (piece, at) in self.pieces.iter_mut().zip(at) {
            piece.aim(at);
        }
        self.hole.target = hole;
        self.hole.w = if hole > 0. { 17. } else { 30. };
        let face = self.kind.is_face();
        self.eyes.target = f32::from(u8::from(face));
        self.turn.target = if face { 0. } else { 1.75 };
        let known = f32::from(u8::from(self.kind != MarkKind::Unknown));
        self.color.target = known;
        self.open.target = known;
        for (kind, amount) in MarkKind::ALL.into_iter().zip(&mut self.loops) {
            amount.target = f32::from(u8::from(kind == self.kind));
        }
    }

    /// What it's doing now: it turns into that from wherever it is.
    pub fn set(&mut self, kind: MarkKind) {
        if self.kind == kind {
            return;
        }
        // (What's left of a hop comes down from where it is.)
        let hop = self.hop();
        self.pieces.iter_mut().for_each(|piece| piece.0[1].x += hop);
        let was_face = self.kind.is_face();
        self.kind = kind;
        if self.loops[kind as usize].x < 0.01 {
            self.clocks[kind as usize] = 0.;
        }
        self.changed = self.t;
        self.aim();
        // The face comes round from the other side it left by.
        if kind.is_face() && !was_face && self.eyes.x < 0.15 {
            self.turn.x = -1.6;
            self.turn.v = 0.;
        }
        if self.reduced {
            self.snap();
        }
    }

    pub fn step(&mut self, dt: f32) {
        self.t += dt;
        self.clocks.iter_mut().for_each(|clock| *clock = (*clock + dt) % ROUND);
        if self.reduced || dt > 2. {
            // (Longer than any change: what it became while nobody looked.)
            self.snap();
        } else {
            self.springs().for_each(|spring| spring.step(dt));
        }
    }

    fn since(&self) -> f32 {
        self.t - self.changed
    }

    fn changing(&self) -> bool {
        let calm = |spring: &Spring| spring.settled(0.004);
        let still = [&self.hole, &self.eyes, &self.turn, &self.open, &self.color].into_iter().all(calm)
            && self.loops.iter().all(calm)
            && self.pieces.iter().flat_map(|piece| &piece.0).all(calm);
        self.since() < CHANGE && !still
    }

    /// When it hops, from when it came to wait on you: twice as it does, every ten seconds for a
    /// minute, then every thirty, and no more after ten minutes.
    fn hop_at(since: f32) -> Option<f32> {
        let gap = if since < 65. { 10. } else { 30. };
        match since {
            s if s < 1.1 => Some(s),
            s if s > 9. && s < HOPS_FOR && s % gap < 0.6 => Some(s % gap),
            _ => None,
        }
    }

    /// How far up a hop it is, in radii.
    fn hop(&self) -> f32 {
        if self.reduced || self.kind != MarkKind::You {
            return 0.;
        }
        let Some(q) = Self::hop_at(self.since()) else { return 0. };
        let arc = |q: f32, height: f32| {
            let u = (q - 0.05) / 0.32;
            if u > 0. && u < 1. { height * (PI * u).sin() } else { 0. }
        };
        -arc(q, 0.2) - if self.since() < 1.1 { arc(q - 0.42, 0.12) } else { 0. }
    }

    /// How soon it needs drawing again (s): 0 while it changes, never while it's still.
    pub fn next_frame_in(&self) -> f32 {
        if self.reduced {
            return f32::INFINITY;
        }
        if self.changing() {
            return 0.;
        }
        match self.kind {
            MarkKind::Unknown => f32::INFINITY,
            MarkKind::You => {
                let since = self.since();
                if Self::hop_at(since).is_some() {
                    return 0.;
                }
                let gap = if since < 60. { 10. } else { 30. };
                let next = ((since / gap).floor() + 1.) * gap;
                if next < HOPS_FOR { next - since } else { f32::INFINITY }
            }
            _ => LOOP_FRAME,
        }
    }

    /// Everything it's drawn of, back to front.
    fn filled(&self, size: f32, color: &str) -> Vec<Filled> {
        let body = Body::of(self.shape);
        let still = self.reduced;
        let clock = |kind: MarkKind| if still { 0. } else { self.clocks[kind as usize] };
        let [mut m, mut a, mut b] = std::array::from_fn(|i| self.pieces[i].now());
        let amount = |kind: MarkKind| if still { 0. } else { self.loops[kind as usize].x };
        let mut line_shift = 0.;

        // Slow loops, each only as strong as its shape is formed.
        let think = amount(MarkKind::Think);
        if think > 0.01 {
            let t = clock(MarkKind::Think);
            let formed = (1. - (m.s - 0.31) / 0.1).clamp(0., 1.);
            for (i, dot) in [&mut a, &mut m, &mut b].into_iter().enumerate() {
                let phase = t / 2. - 0.1 - i as f32 / 3.;
                let beat = (-(phase - phase.round()).powi(2) / 0.04).exp();
                dot.y -= think * 0.13 * beat;
                dot.a *= 1. - think * formed * 0.45 * (1. - beat);
            }
        } else if still && self.kind == MarkKind::Think {
            (a.a, b.a) = (0.55, 0.55);
        }
        let look = amount(MarkKind::Look);
        if look > 0.01 {
            let t = clock(MarkKind::Look);
            a.x -= look * body.eye * 0.3 * (1. - (1.9 * (TAU * t / 3.6).cos()).tanh() / 1.9f32.tanh());
        }
        let make = amount(MarkKind::Make);
        if make > 0.01 {
            let t = clock(MarkKind::Make);
            // It writes, then the paper moves on.
            let (from, to) = (-0.4, 0.14);
            let (line, q) = ((t / 3.4).floor(), (t / 3.4).fract());
            let writes = q < 0.765;
            let u = if writes { smooth(q / 0.765) } else { 1. - smooth((q - 0.765) / 0.235) };
            let x = lerp(from, to, u);
            line_shift = -(to - from) * (line + if writes { 0. } else { 1. - u });
            m.x += make * (x + 0.335 - m.x);
            m.y += make * a.wave * 0.85 * ((x - line_shift) * WAVE).sin();
            m.rot += make * 0.05 * ((x - line_shift + 0.15) * WAVE).sin();
            let left = -0.94;
            a.x += make * ((left + x) / 2. - a.x);
            a.w += make * ((x - left) / 2. + 0.02 - a.w);
        }
        let other = amount(MarkKind::Other);
        if other > 0.01 {
            let (s, c) = (TAU * clock(MarkKind::Other) / 6.).sin_cos();
            let (x, y) = (a.x - m.x, a.y - m.y);
            a.x = lerp(a.x, m.x + x * c - y * s, other);
            a.y = lerp(a.y, m.y + x * s + y * c, other);
        }
        let hop = self.hop();

        let outline = |p: &Rest| -> Vec<P> {
            let mix = p.bar.clamp(0., 1.);
            let bar = (mix > 0.001).then(|| bar(p.w.max(0.02), p.h.max(0.02)));
            let (size, nib) = (p.s.max(0.), p.nib.clamp(0., 1.));
            let (s, c) = p.rot.sin_cos();
            (0..N)
                .map(|i| {
                    let (mut x, mut y) = (lerp(body.out[i].0, body.nib[i].0, nib) * size, lerp(body.out[i].1, body.nib[i].1, nib) * size);
                    if let Some(bar) = &bar {
                        (x, y) = (lerp(x, bar[i].0, mix), lerp(y, bar[i].1, mix));
                    }
                    // (Moved along the wave's own slope, so the line keeps its thickness.)
                    if p.wave.abs() > 0.002 {
                        let q = p.x + x - line_shift;
                        let (gs, gc) = (p.wave * WAVE * (q * WAVE).cos()).atan().sin_cos();
                        x -= y * gs;
                        y = p.wave * (q * WAVE).sin() + y * gc;
                    }
                    (p.x + x * c - y * s, p.y + hop + x * s + y * c)
                })
                .collect()
        };
        let mut filled = Vec::with_capacity(5);
        for piece in [&a, &b] {
            if piece.s > 0.03 || piece.bar > 0.5 {
                filled.push(Filled { outline: outline(piece), hole: None, ink: Ink::Body(piece.a.clamp(0., 1.)) });
            }
        }
        let eye = self.hole.x.clamp(0., 1.) * body.eye;
        let hole = (eye > 0.02).then(|| {
            (0..40)
                .map(|i| {
                    let (s, c) = (TAU * i as f32 / 40.).sin_cos();
                    (m.x + m.s * (body.hub.0 + eye * c), m.y + hop + m.s * (body.hub.1 + eye * s))
                })
                .collect()
        });
        filled.push(Filled { outline: outline(&m), hole, ink: Ink::Body(m.a.clamp(0., 1.)) });

        let there = self.eyes.x.clamp(0., 1.) * (1. - (m.bar * 3.).clamp(0., 1.));
        if there > 0.03 && m.s > 0.3 {
            let as_it = |kind: MarkKind| self.loops[kind as usize].x.clamp(0., 1.);
            let pose = Pose {
                scale: (0.55 + 0.45 * there) * there * (1. + 0.1 * as_it(MarkKind::You)),
                turn: self.turn.x,
                open: [self.open.x; 2],
                // (Straight at you, or down: never off to where this face likes to look.)
                focused: there,
                gy: lerp(-0.04, 0.1, as_it(MarkKind::Unknown)),
                ..Pose::rest()
            };
            eyes(self.shape, color, &pose, size, |points| {
                let scale = m.s.min(1.);
                let outline = points.into_iter().map(|(x, y)| (m.x + x * scale, m.y + hop + y * scale)).collect();
                filled.push(Filled { outline, hole: None, ink: Ink::Eye });
            });
        }
        filled
    }

    /// Paints it in the middle of a square `bounds`, in the bot's `color`. The circling piece and a
    /// hop reach a little past it.
    pub fn paint(&self, bounds: Bounds<Pixels>, color: &str, tone: &BotTone, window: &mut Window) {
        let size = f32::from(bounds.size.width);
        let (center, r) = (bounds.center(), radius(size));
        let place = |p: &P| -> Point<Pixels> { center + point(px(p.0 * r), px(p.1 * r)) };
        let paint: Hsla = body(self.shape, color, tone, self.color.x.clamp(0., 1.));
        for filled in self.filled(size, color) {
            let mut path = PathBuilder::fill();
            for points in std::iter::once(&filled.outline).chain(&filled.hole) {
                path.move_to(place(&points[0]));
                points[1..].iter().for_each(|p| path.line_to(place(p)));
                path.close();
            }
            let ink = match filled.ink {
                Ink::Body(alpha) => paint.opacity(alpha),
                Ink::Eye => tone.eye,
            };
            if let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: [MarkKind; 6] = MarkKind::ALL;

    fn run(mark: &mut Mark, seconds: f32) {
        for _ in 0..(seconds * 120.).round() as usize {
            mark.step(1. / 120.);
        }
    }

    /// How far the furthest point of the body moves from one frame to the next, in points at 18 pt.
    fn moved(before: &[Filled], after: &[Filled]) -> f32 {
        let of = |filled: &[Filled]| filled.iter().rfind(|f| matches!(f.ink, Ink::Body(_))).unwrap().outline.clone();
        of(before).iter().zip(of(after)).map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1)).fold(0., f32::max) * radius(18.)
    }

    #[test]
    fn the_boxs_words_name_every_kind() {
        let named = ["think", "look", "make", "other", "you", "none"].map(MarkKind::of);
        assert_eq!(named, EVERY);
        assert_eq!(MarkKind::of("something newer"), MarkKind::Think, "work, never a face or a grey one");
    }

    #[test]
    fn outlines_start_at_the_top_and_go_the_same_way_round() {
        for shape in Shape::ALL {
            let body = Body::of(shape);
            for (name, points) in [("body", &body.out), ("pen", &body.nib), ("bar", &bar(0.48, 0.105))] {
                assert_eq!(points.len(), N);
                let area: f32 = points.iter().enumerate().map(|(i, a)| { let b = points[(i + 1) % N]; a.0 * b.1 - b.0 * a.1 }).sum();
                assert!(area > 0., "{shape:?} {name} goes clockwise");
                assert!(points[0].1 < points[N / 2].1, "{shape:?} {name} starts at the top");
            }
            assert!(body.eye > 0.3, "{shape:?} has room for its eye: {}", body.eye);
        }
    }

    #[test]
    fn only_a_face_has_eyes_and_only_looking_is_hollow() {
        for shape in Shape::ALL {
            for kind in EVERY {
                let filled = Mark::new(shape, kind).filled(18., "coral");
                let eyes = filled.iter().filter(|f| f.ink == Ink::Eye).count();
                assert_eq!(eyes, if kind.is_face() { 2 } else { 0 }, "{shape:?} {kind:?}");
                assert_eq!(filled.iter().any(|f| f.hole.is_some()), kind == MarkKind::Look, "{shape:?} {kind:?}");
            }
        }
    }

    #[test]
    fn every_change_is_drawn_in_between_and_done_in_a_third_of_a_second() {
        for from in EVERY {
            for to in EVERY.into_iter().filter(|to| *to != from) {
                let mut mark = Mark::new(Shape::Round, from);
                run(&mut mark, 1.);
                mark.set(to);
                assert_eq!(mark.next_frame_in(), 0.);
                let mut before = mark.filled(18., "coral");
                for _ in 0..60 {
                    mark.step(1. / 60.);
                    let after = mark.filled(18., "coral");
                    assert!(moved(&before, &after) < 2.6, "{from:?} to {to:?} moves in small steps: {}", moved(&before, &after));
                    before = after;
                }
                // (By 0.32 s what's left is less than half a point.)
                let mut mark = Mark::new(Shape::Round, from);
                mark.set(to);
                run(&mut mark, 0.32);
                let (now, there) = (mark.pieces[0].now(), rest(to, Body::of(Shape::Round)).0[0]);
                assert!(((now.x - there.x).hypot(now.y - there.y) + (now.s - there.s).abs()) * radius(18.) < 0.5, "{from:?} to {to:?}");
            }
        }
    }

    #[test]
    fn a_change_can_be_cut_off_by_another() {
        for (from, to, last) in EVERY.iter().flat_map(|a| EVERY.iter().flat_map(move |b| EVERY.iter().map(move |c| (*a, *b, *c)))) {
            let mut mark = Mark::new(Shape::Gem, from);
            mark.set(to);
            run(&mut mark, 0.12);
            let before = mark.filled(18., "sky");
            mark.set(last);
            assert!(moved(&before, &mark.filled(18., "sky")) < 0.8, "{from:?} to {to:?} to {last:?} goes on from where it is");
        }
        let mut mark = Mark::new(Shape::Gem, MarkKind::Think);
        mark.set(MarkKind::You);
        run(&mut mark, 0.12);
        mark.set(MarkKind::Make);
        run(&mut mark, 2.);
        assert!(!mark.changing(), "and it settles");
    }

    #[test]
    fn it_asks_for_frames_only_while_something_moves() {
        let settled = |kind| { let mut mark = Mark::new(Shape::Round, MarkKind::Think); mark.set(kind); run(&mut mark, 1.5); mark };
        for kind in [MarkKind::Think, MarkKind::Look, MarkKind::Make, MarkKind::Other] {
            let mut mark = Mark::new(Shape::Round, kind);
            run(&mut mark, 2.);
            assert_eq!(mark.next_frame_in(), LOOP_FRAME, "{kind:?}");
        }
        assert_eq!(settled(MarkKind::Unknown).next_frame_in(), f32::INFINITY);
        let mut you = settled(MarkKind::You);
        assert!((you.next_frame_in() - 8.5).abs() < 0.1, "still until its next hop: {}", you.next_frame_in());
        // Every hop, until ten minutes in: slept through exactly, as a view sleeps.
        let mut hops = 0;
        while you.next_frame_in().is_finite() {
            let wait = you.next_frame_in();
            if wait > 1. { hops += 1; }
            you.step(if wait == 0. { 1. / 60. } else { wait + 0.001 });
            assert!(you.t < 700.);
        }
        assert_eq!(hops, 6 + 18, "six in the first minute, then two a minute");
        assert_eq!(you.filled(18., "coral").iter().filter(|f| f.ink == Ink::Eye).count(), 2, "and it still looks at you");
    }

    #[test]
    fn reduce_motion_changes_at_once_and_still_tells_them_apart() {
        let mut seen: Vec<Vec<(i32, i32)>> = Vec::new();
        for kind in EVERY {
            let mut mark = Mark::new(Shape::Round, if kind == MarkKind::Think { MarkKind::You } else { MarkKind::Think });
            mark.set_reduced(true);
            mark.set(kind);
            assert_eq!(mark.next_frame_in(), f32::INFINITY);
            let points = |mark: &Mark| -> Vec<(i32, i32)> {
                mark.filled(18., "coral").iter().flat_map(|f| f.outline.iter().chain(f.hole.iter().flatten())).map(|p| ((p.0 * 100.) as i32, (p.1 * 100.) as i32)).collect()
            };
            let at_once = points(&mark);
            run(&mut mark, 3.);
            assert_eq!(points(&mark), at_once, "{kind:?} holds still");
            assert!(!seen.contains(&at_once), "{kind:?} looks like another");
            seen.push(at_once);
        }
    }

    #[test]
    fn it_stays_by_its_slot() {
        // A row is 24 pt high: nothing reaches further than half a point past it.
        for shape in Shape::ALL {
            for kind in EVERY {
                let mut mark = Mark::new(shape, MarkKind::Think);
                mark.set(kind);
                for _ in 0..(8 * 24) {
                    mark.step(1. / 24.);
                    for p in mark.filled(18., "coral").iter().flat_map(|f| &f.outline) {
                        let (x, y) = (p.0 * radius(18.), p.1 * radius(18.));
                        assert!(x.abs() < 14. && y.abs() < 14., "{shape:?} {kind:?} reaches ({x}, {y})");
                    }
                }
            }
        }
    }
}
