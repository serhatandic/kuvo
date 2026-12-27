//! A bot, drawn: its look (Playful), its motion in each state, and the painting of a pose.
//!
//! What a bot is doing is the box's (`bots.now.state`); this only draws it. The app keeps one
//! [`Motion`] per bot and [`Manner`] and steps it as its copies draw, so a bot's copies in lists move
//! as one creature.

pub mod face;
pub mod gaze;
pub mod look;
pub mod motion;
pub mod paint;

pub use face::{Face, Look, Nod};
pub use gaze::Gaze;
pub use look::{Shape, face_fill};
pub use motion::{Glyph, Manner, Motion, Pose, State, seed_of};
pub use paint::paint_bot;
