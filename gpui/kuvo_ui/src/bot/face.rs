//! The face beside the working line: a bot's own body and eyes, which say what its turn is doing
//! without a loop. It nods once when a step finishes, looks at the words while a step runs, up as it
//! thinks, and at you when it needs you. Between those it rests, and asks for no frame.
//!
//! When it nods and where it looks are the box's (`activity.line`); this only draws it.

use gpui::{App, Bounds, PathBuilder, Pixels, Point, Window, point, px};

use super::look::{body, edge, eye_ink};
use super::material::Drawing;
use super::motion::{Pose, Spring};
use super::paint::{eyes, fill_body, radius};
use super::picture::{Pace, Wears, paint_made};
use crate::theme::ActiveTheme;

/// Where it looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// Ahead: nothing has come yet.
    #[default]
    Start,
    /// At the words beside it: a step runs, or has just ended.
    Work,
    /// Up: it thinks.
    Think,
    /// At you: it waits for you.
    You,
    /// Nowhere: grey and shut, no one can say what it does.
    Shut,
    /// Where this face always looks: it writes to you, or has nothing to say.
    Rest,
}

impl Look {
    pub const ALL: [Look; 6] = [Look::Start, Look::Work, Look::Think, Look::You, Look::Shut, Look::Rest];

    /// The look the box names; one this doesn't know is work of some kind.
    pub fn of(name: &str) -> Look {
        match name {
            "start" => Look::Start,
            "think" => Look::Think,
            "you" => Look::You,
            "shut" => Look::Shut,
            "rest" => Look::Rest,
            _ => Look::Work,
        }
    }

    /// Where its eyes are (in radii, and the angle they lean at), how open and how large.
    fn eyes(self) -> [f32; 5] {
        let [x, y, degrees, open, size] = match self {
            Look::Start => [0.12, -0.06, -12., 1., 1.],
            Look::Work => [0.27, 0.13, 8., 0.86, 1.],
            Look::Think => [0.12, -0.3, -14., 1., 1.],
            Look::You => [0., -0.03, 0., 1.08, 1.08],
            Look::Shut => [0., 0.12, 0., 0., 1.],
            Look::Rest => [0., 0., 0., 1., 1.],
        };
        [x, y, degrees.to_radians(), open, size]
    }
}

/// Down in this long, and back by then (s).
const DOWN: f32 = 0.09;
const BACK: f32 = 0.38;
/// Another step finished within this of a nod is part of it (s).
const AGAIN: f32 = 0.3;

/// One nod, so many seconds after a step finished: 0 at rest, 1 at its lowest.
#[derive(Clone, Copy, Debug, Default)]
pub struct Nod(Option<f32>);

impl Nod {
    pub fn begin(&mut self) {
        if self.0.is_none_or(|t| t > AGAIN) {
            self.0 = Some(0.);
        }
    }

    pub fn step(&mut self, dt: f32) {
        self.0 = self.0.map(|t| t + dt).filter(|t| *t < BACK);
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    pub fn moves(self) -> bool {
        self.0.is_some()
    }

    pub fn depth(self) -> f32 {
        match self.0 {
            None => 0.,
            Some(t) if t < DOWN => 1. - (1. - t / DOWN).powi(3),
            Some(t) => {
                let t = ((t - DOWN) / (BACK - DOWN)).clamp(0., 1.);
                1. - t * t * (3. - 2. * t)
            }
        }
    }
}

/// A face, moving: tell it where to [`look`](Self::look) and when to nod, [`step`](Self::step) it as
/// time passes, and [`paint`](Self::paint) it.
#[derive(Clone, Debug)]
pub struct Face {
    look: Look,
    /// x, y, lean, openness, size.
    eyes: [Spring; 5],
    color: Spring,
    /// How far its eyes are where this face always looks.
    home: Spring,
    pub nod: Nod,
    /// How long it has moved (s).
    clock: f32,
}

impl Face {
    pub fn new(look: Look) -> Face {
        let [x, y, lean, open, size] = look.eyes();
        let mut face = Face {
            look,
            eyes: [Spring::new(x, 15., 1.), Spring::new(y, 15., 1.), Spring::new(lean, 15., 1.), Spring::new(open, 18., 1.), Spring::new(size, 15., 1.)],
            color: Spring::new(1., 9., 1.),
            home: Spring::new(0., 15., 1.),
            nod: Nod::default(),
            clock: 0.,
        };
        face.aim();
        face.snap();
        face
    }

    fn aim(&mut self) {
        for (eye, to) in self.eyes.iter_mut().zip(self.look.eyes()) {
            eye.target = to;
        }
        self.color.target = f32::from(u8::from(self.look != Look::Shut));
        self.home.target = f32::from(u8::from(self.look == Look::Rest));
    }

    fn springs(&mut self) -> impl Iterator<Item = &mut Spring> {
        self.eyes.iter_mut().chain([&mut self.color, &mut self.home])
    }

    pub fn look(&mut self, look: Look) {
        self.look = look;
        self.aim();
    }

    /// Where it's going, at once.
    pub fn snap(&mut self) {
        self.springs().for_each(Spring::snap);
        self.nod.stop();
    }

    pub fn step(&mut self, dt: f32) {
        if self.moves() {
            self.clock += dt.min(0.1);
        }
        // (Longer than any change: what it became while nobody looked.)
        if dt > 0.5 {
            self.snap();
        } else {
            self.springs().for_each(|spring| spring.step(dt));
            self.nod.step(dt);
        }
        if !self.turns() {
            self.springs().for_each(Spring::snap);
        }
    }

    fn turns(&self) -> bool {
        !self.eyes.iter().chain([&self.color, &self.home]).all(|spring| spring.settled(0.004))
    }

    /// Whether it needs drawing again.
    pub fn moves(&self) -> bool {
        self.nod.moves() || self.turns()
    }

    /// Paints it filling a square `bounds`. A nod reaches a little under it.
    pub fn paint(&self, bounds: Bounds<Pixels>, wears: Wears<'_>, window: &mut Window, cx: &mut App) {
        let Wears { shape, color, material } = wears;
        let tone = &cx.theme().colors.art.bot.clone();
        let nod = self.nod.depth();
        let [x, y, lean, open, eye] = self.eyes.map(|spring| spring.x);
        let pose = Pose { gx: x, gy: y + nod * 0.3, gaze_angle: lean, open: [open; 2], scale: eye, focused: 1. - self.home.x, color: self.color.x.clamp(0., 1.), ..Pose::rest() };
        let pace = Pace { clock: self.clock, next: if self.moves() { 0. } else { f32::INFINITY } };
        let (down, squash) = (nod * 0.13, (1. + nod * 0.02, 1. - nod * 0.05));
        let made = paint_made("face", bounds, wears, pace, window, cx, |side, scale| Drawing::face(shape, color, material, &pose, down, squash, side, scale, tone), |_| ());
        if made {
            return;
        }
        let size = f32::from(bounds.size.width);
        let (center, r) = (bounds.center(), radius(size));
        let place = |(x, y): (f32, f32)| -> Point<Pixels> { center + point(px(x * r), px((y + down) * r)) };
        let fill = |points: &[Point<Pixels>], ink: gpui::Hsla, window: &mut Window| {
            let mut path = PathBuilder::fill();
            path.move_to(points[0]);
            points[1..].iter().for_each(|p| path.line_to(*p));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        };
        let outline: Vec<(f32, f32)> = shape.outline().iter().map(|(x, y)| (x * squash.0, y * squash.1)).collect();
        let outline: Vec<_> = outline.into_iter().map(place).collect();
        fill_body(&outline, body(shape, color, tone, pose.color), edge(color, tone, pose.color), &mut |points, ink| fill(points, ink, window));
        eyes(shape, color, &pose, size, |points, _| fill(&points.into_iter().map(place).collect::<Vec<_>>(), eye_ink(color, tone), window));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(face: &mut Face, seconds: f32) -> usize {
        let frames = (seconds * 60.).round() as usize;
        (0..frames).filter(|_| { let moves = face.moves(); face.step(1. / 60.); moves }).count()
    }

    #[test]
    fn it_nods_once_down_quickly_and_back_slowly() {
        let mut face = Face::new(Look::Work);
        assert_eq!(run(&mut face, 2.), 0, "at rest it asks for nothing");
        face.nod.begin();
        let depths: Vec<f32> = (0..24).map(|_| { face.step(1. / 60.); face.nod.depth() }).collect();
        let lowest = depths.iter().copied().fold(0., f32::max);
        let at = depths.iter().position(|depth| *depth == lowest).unwrap();
        assert!(lowest > 0.95 && (4..=6).contains(&at), "lowest after 90 ms: {depths:?}");
        assert!(depths[at..].windows(2).all(|pair| pair[1] <= pair[0]) && depths[22..].iter().all(|depth| *depth == 0.), "{depths:?}");
        assert_eq!(run(&mut face, 2.), 0, "and still again");
    }

    #[test]
    fn steps_that_finish_together_are_one_nod() {
        let mut face = Face::new(Look::Work);
        face.nod.begin();
        run(&mut face, 0.15);
        let before = face.nod.depth();
        face.nod.begin();
        assert_eq!(face.nod.depth(), before, "it goes on, and doesn't start again");
    }

    #[test]
    fn a_look_settles_and_can_be_cut_off() {
        for to in Look::ALL {
            let mut face = Face::new(Look::Work);
            face.look(to);
            assert!(run(&mut face, 3.) < 90, "{to:?} comes to rest");
            assert_eq!(face.eyes.map(|spring| spring.x), to.eyes());
            face.look(Look::Think);
            run(&mut face, 0.1);
            let before = face.eyes[1].x;
            face.look(to);
            assert_eq!(face.eyes[1].x, before, "from where it is");
        }
    }

    #[test]
    fn the_boxs_words_name_every_look() {
        assert_eq!(["start", "work", "think", "you", "shut", "rest"].map(Look::of), Look::ALL);
        assert_eq!(Look::of("something newer"), Look::Work, "never a face that asks for you or a grey one");
    }
}
