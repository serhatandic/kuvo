//! The face beside the working line: a bot's own body and eyes, which act out what its turn is at.
//!
//! What it's at is the box's (`activity.line`); this only draws it, by the movements every face in the
//! app makes ([`acts`](super::motion::acts)).

use gpui::{App, Bounds, Hsla, Pixels, Window};

use super::motion::acts::{Actor, Attention, Expression, Moment, Movement};
use super::picture::{Pace, Wears, paint_bot};
use crate::theme::ActiveTheme;

/// The ring around one that's over another (points).
const RING: f32 = 1.5;

/// What it's at, as its line says it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// Nothing has come yet.
    #[default]
    Start,
    Think,
    /// It thinks, after several steps in a row didn't work.
    Unsure,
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
    pub const ALL: [Look; 13] = [
        Look::Start, Look::Think, Look::Unsure, Look::Read, Look::Search, Look::Web, Look::Work, Look::Wait, Look::Again, Look::You, Look::Ok, Look::Shut, Look::Rest,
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

    /// How a face acts it out. A question and a permission are the same tilt, with one eye wide or one
    /// narrowed.
    fn act(self) -> (Movement, Expression) {
        let own = |movement| (movement, Expression::Own);
        match self {
            Look::Start => own(Movement::Dots),
            Look::Think => own(Movement::Think),
            Look::Read => own(Movement::Read),
            Look::Search => own(Movement::Search),
            Look::Web => own(Movement::Around),
            Look::Work => own(Movement::Work),
            Look::Wait => own(Movement::Wait),
            Look::Unsure => (Movement::Think, Expression::Unsure),
            Look::Again => (Movement::Again, Expression::Unsure),
            Look::You => (Movement::Ask, Expression::Curious),
            Look::Ok => (Movement::Ask, Expression::Unsure),
            Look::Shut => own(Movement::Shut),
            Look::Rest => own(Movement::Rest),
        }
    }
}

/// A face, moving: tell it what to [`look`](Self::look) like, [`step`](Self::step) it as time passes,
/// and [`paint`](Self::paint) it.
#[derive(Clone, Debug)]
pub struct Face {
    actor: Actor,
}

impl Face {
    pub fn new(look: Look) -> Face {
        let (movement, expression) = look.act();
        Face { actor: Actor::new(movement, expression) }
    }

    /// So many seconds into it already, beside others.
    pub fn ahead(self, seconds: f32) -> Face {
        Face { actor: self.actor.ahead(seconds) }
    }

    pub fn look(&mut self, look: Look) {
        let (movement, expression) = look.act();
        self.actor.act(movement, expression);
    }

    /// Does this once, and goes on with what it's at.
    pub fn play(&mut self, moment: Moment) {
        self.actor.play(moment);
    }

    /// Has its eyes on this for as long as it's told so.
    pub fn attend(&mut self, attention: Option<Attention>) {
        self.actor.attend(attention);
    }

    pub fn step(&mut self, dt: f32) {
        self.actor.step(dt);
    }

    /// What it does once now, and what it has its eyes on: for tests.
    #[doc(hidden)]
    pub fn doing(&self) -> (Option<Moment>, Option<Attention>) {
        self.actor.doing()
    }

    /// How long until it needs another picture (s): none if it's still for good.
    pub fn wait(&self) -> Option<f32> {
        self.actor.wait()
    }

    /// Paints it filling a square `bounds`; `still`, the one picture of what it's at; with a ring of
    /// `around` where it's over another.
    pub fn paint(&self, id: &str, bounds: Bounds<Pixels>, wears: Wears<'_>, still: bool, around: Option<Hsla>, window: &mut Window, cx: &mut App) {
        let tone = cx.theme().colors.art.bot.clone();
        let pose = if still { self.actor.picture() } else { self.actor.pose() };
        let pace = Pace { clock: self.actor.clock(), next: if still { f32::INFINITY } else { self.wait().unwrap_or(f32::INFINITY) } };
        paint_bot(id, bounds, wears, &pose, pace, around.map(|around| (around, RING)), &tone, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
