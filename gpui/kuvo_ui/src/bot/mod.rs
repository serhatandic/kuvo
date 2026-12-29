//! A bot, drawn: its look (Playful), its motion in each state, and the painting of a pose.
//!
//! What a bot is doing is the box's (`bots.now.state`); this only draws it. The app keeps one
//! [`Motion`] per bot and [`Manner`] and steps it as its copies draw, so a bot's copies in lists move
//! as one creature.

pub mod acting;
pub mod face;
pub mod gaze;
pub mod look;
mod material;
pub mod motion;
pub mod paint;
mod picture;
mod swatch;

pub use acting::{FaceStage, StagedFace};
pub use face::{Face, Look};
pub use gaze::Gaze;
pub use look::{Material, Shape};
pub use motion::acts::{Actor, Attention, Expression, Moment, Movement};
pub use motion::{Glyph, Manner, Motion, Pose, State, seed_of};
pub use picture::{Pace, Wears, paint_bot, pictures_drawn, pictures_kept};
pub use swatch::{swatch, swatch_rows};
