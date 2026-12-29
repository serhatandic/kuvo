//! The face beside the working line: a bot's own body and eyes, which say what its turn is doing. It
//! looks at the words while it's at work, up as it thinks, and at you when it needs you.
//!
//! Where it looks is the box's (`activity.line`); this only draws it.

use gpui::{App, Bounds, PathBuilder, Pixels, Point, Window, point, px};

use super::look::{body, edge, eye_ink};
use super::material::Drawing;
use super::motion::{Pose, Spring};
use super::paint::{eyes, fill_body, radius};
use super::picture::{Pace, Wears, paint_made};
use crate::theme::ActiveTheme;

/// What it's at, as its line says it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// Nothing has come yet.
    #[default]
    Start,
    Think,
    /// It reads files, or looks for something in them or on the web.
    Read,
    Search,
    Web,
    /// It writes, runs a command, or does something this doesn't know.
    Work,
    /// It waits for something that isn't you.
    Wait,
    /// The model didn't answer: it's asked again.
    Again,
    /// It waits for your answer, or for your OK.
    You,
    Ok,
    /// No one can say what it does.
    Shut,
    /// It writes to you, or has nothing to say.
    Rest,
}

impl Look {
    pub const ALL: [Look; 12] = [
        Look::Start, Look::Think, Look::Read, Look::Search, Look::Web, Look::Work, Look::Wait, Look::Again, Look::You, Look::Ok, Look::Shut, Look::Rest,
    ];

    /// The look the box names, and what kind of work it is; one this doesn't know is work.
    pub fn of(name: &str, kind: Option<&str>) -> Look {
        match (name, kind) {
            ("start", _) => Look::Start,
            ("think", _) => Look::Think,
            ("you", Some("ok")) => Look::Ok,
            ("you", _) => Look::You,
            ("shut", _) => Look::Shut,
            ("rest", _) => Look::Rest,
            (_, Some("reading")) => Look::Read,
            (_, Some("searching")) => Look::Search,
            (_, Some("web")) => Look::Web,
            (_, Some("waiting")) => Look::Wait,
            (_, Some("again")) => Look::Again,
            _ => Look::Work,
        }
    }

    /// Whether it goes on by itself: its words have the light.
    pub fn lit(self) -> bool {
        !matches!(self, Look::Start | Look::You | Look::Ok | Look::Shut | Look::Rest)
    }

    /// Whether it needs you.
    pub fn asks(self) -> bool {
        matches!(self, Look::You | Look::Ok)
    }

    /// Where its eyes are (in radii, and the angle they lean at), how open and how large.
    fn eyes(self) -> [f32; 5] {
        let [x, y, degrees, open, size] = match self {
            Look::Start => [0.12, -0.06, -12., 1., 1.],
            Look::Read | Look::Search | Look::Web | Look::Work | Look::Wait | Look::Again => [0.27, 0.13, 8., 0.86, 1.],
            Look::Think => [0.12, -0.3, -14., 1., 1.],
            Look::You | Look::Ok => [0., -0.03, 0., 1.08, 1.08],
            Look::Shut => [0., 0.12, 0., 0., 1.],
            Look::Rest => [0., 0., 0., 1., 1.],
        };
        [x, y, degrees.to_radians(), open, size]
    }
}

/// A face, moving: tell it where to [`look`](Self::look), [`step`](Self::step) it as time passes, and
/// [`paint`](Self::paint) it.
#[derive(Clone, Debug)]
pub struct Face {
    look: Look,
    /// x, y, lean, openness, size.
    eyes: [Spring; 5],
    color: Spring,
    /// How far its eyes are where this face always looks.
    home: Spring,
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
        self.turns()
    }

    /// Paints it filling a square `bounds`.
    pub fn paint(&self, bounds: Bounds<Pixels>, wears: Wears<'_>, window: &mut Window, cx: &mut App) {
        let Wears { shape, color, material } = wears;
        let tone = &cx.theme().colors.art.bot.clone();
        let [x, y, lean, open, eye] = self.eyes.map(|spring| spring.x);
        let pose = Pose { gx: x, gy: y, gaze_angle: lean, open: [open; 2], scale: eye, focused: 1. - self.home.x, color: self.color.x.clamp(0., 1.), ..Pose::rest() };
        let pace = Pace { clock: self.clock, next: if self.moves() { 0. } else { f32::INFINITY } };
        let made = paint_made("face", bounds, wears, pace, window, cx, |side, scale| Drawing::face(shape, color, material, &pose, 0., (1., 1.), side, scale, tone), |_| ());
        if made {
            return;
        }
        let size = f32::from(bounds.size.width);
        let (center, r) = (bounds.center(), radius(size));
        let place = |(x, y): (f32, f32)| -> Point<Pixels> { center + point(px(x * r), px(y * r)) };
        let fill = |points: &[Point<Pixels>], ink: gpui::Hsla, window: &mut Window| {
            let mut path = PathBuilder::fill();
            path.move_to(points[0]);
            points[1..].iter().for_each(|p| path.line_to(*p));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        };
        let outline: Vec<_> = shape.outline().iter().copied().map(place).collect();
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
        assert_eq!(["start", "think", "work", "you", "shut", "rest"].map(|name| Look::of(name, None)), [Look::Start, Look::Think, Look::Work, Look::You, Look::Shut, Look::Rest]);
        assert_eq!(["reading", "searching", "web", "waiting", "again"].map(|kind| Look::of("work", Some(kind))), [Look::Read, Look::Search, Look::Web, Look::Wait, Look::Again]);
        assert_eq!(Look::of("you", Some("ok")), Look::Ok);
        for newer in [Look::of("something newer", None), Look::of("work", Some("something newer"))] {
            assert_eq!(newer, Look::Work, "never a face that asks for you or a grey one");
        }
    }
}
