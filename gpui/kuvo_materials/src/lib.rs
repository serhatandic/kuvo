//! What a bot can be made of besides flat colour: plush, a sticker, a display of small lights, or
//! wound of yarn.
//!
//! A [`Figure`] (an outline, where it stands, its eyes and colours) is drawn on the CPU into a
//! [`Picture`], the same on every system and without a graphics card. Whoever shows it keeps the
//! picture for as long as nothing in it changes.

mod distance;
mod lanes;
mod matrix;
mod plush;
mod scene;
mod sticker;
mod yarn;

pub use scene::{DIRECTIONS, Eye, Figure, Outline, Picture, Rgb, Transform, VIEW};

/// What a body is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Material {
    Plush,
    Sticker,
    Matrix,
    Yarn,
}

impl Material {
    pub const ALL: [Material; 4] = [Material::Plush, Material::Sticker, Material::Matrix, Material::Yarn];

    /// Draws a figure over what's in the picture.
    pub fn draw(self, picture: &mut Picture, figure: &Figure) {
        self.body(picture, figure);
        self.eyes(picture, figure);
    }

    /// The body alone, its eyes not on it yet. (It's the same wherever they look, but for a
    /// sticker's: its fold and stars keep clear of them.)
    pub fn body(self, picture: &mut Picture, figure: &Figure) {
        match self {
            Material::Plush => plush::body(picture, figure),
            Material::Sticker => sticker::body(picture, figure),
            Material::Matrix => matrix::body(picture, figure),
            Material::Yarn => yarn::body(picture, figure),
        }
    }

    pub fn eyes(self, picture: &mut Picture, figure: &Figure) {
        match self {
            Material::Plush => plush::eyes(picture, figure),
            Material::Sticker => sticker::eyes(picture, figure),
            Material::Matrix => matrix::eyes(picture, figure),
            Material::Yarn => yarn::eyes(picture, figure),
        }
    }
}
