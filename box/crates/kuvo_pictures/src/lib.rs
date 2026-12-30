//! File pictures on the paired connection. The computer with the file alone decides
//! whether a copy is current. The desktop uses this same box code for local thumbnails
//! and for the private, disposable copies beside its resident's other peer copies.

mod copies;
pub use copies::Copies;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use sha2::{Digest, Sha256};
use std::io::Cursor;

pub const FEATURE: &str = "file.pictures";
pub const SAME: &str = "; kuvo-same=1";
pub const SIDE: u32 = 1120; // 560 points at 2x
const SOURCE: &str = "; kuvo-source=";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Chat,
    Original,
    Tile,
}

pub struct Picture {
    pub bytes: Vec<u8>,
    pub mime: Option<String>,
    /// Present only for a reduced picture. Never offer its pixels for saving.
    pub source: Option<Source>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub size: u64,
    digest: [u8; 32],
}

impl Source {
    pub fn of(bytes: &[u8], width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            size: bytes.len() as u64,
            digest: Sha256::digest(bytes).into(),
        }
    }

    pub fn content_type(&self, mime: &str) -> String {
        format!(
            "{mime}{SOURCE}{}.{}.{}.{}",
            hex::encode(self.digest),
            self.width,
            self.height,
            self.size
        )
    }

    fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split('.');
        let mut digest = [0; 32];
        hex::decode_to_slice(fields.next()?, &mut digest).ok()?;
        let width = fields.next()?.parse().ok()?;
        let height = fields.next()?.parse().ok()?;
        let size = fields.next()?.parse().ok()?;
        (width > 0 && height > 0 && fields.next().is_none()).then_some(Self {
            width,
            height,
            size,
            digest,
        })
    }
}

fn decode_large(bytes: &[u8], w: u32, h: u32) -> Option<(DynamicImage, u32, u32)> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if matches!(reader.format(), None | Some(ImageFormat::Gif)) {
        return None;
    }
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if (width <= w && height <= h)
        || width.min(height) == 0
        || decoder.total_bytes() > 256 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut decoded = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        decoded.apply_orientation(orientation);
    }
    Some((decoded, width, height))
}

/// The same filter, orientation and encoders for a local picture and a remote one.
/// Animated GIFs and vector images have always been drawn from the original.
pub fn thumbnail(bytes: &[u8], side: u32) -> Option<(Vec<u8>, &'static str, u32, u32)> {
    let (decoded, width, height) = decode_large(bytes, side, side)?;
    let small = decoded.thumbnail(side, side);
    let mut out = Cursor::new(Vec::new());
    let mime = if small.color().has_alpha() {
        small.write_to(&mut out, ImageFormat::Png).ok()?;
        "image/png"
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode_image(&small.to_rgb8())
            .ok()?;
        "image/jpeg"
    };
    Some((out.into_inner(), mime, width, height))
}

/// A composer's tile covers its rectangle, unlike a picture in the flow. Crop before
/// scaling so a tall screenshot doesn't require a correspondingly tall intermediate.
pub fn tile(bytes: &[u8], width: u32, height: u32) -> Option<(Vec<u8>, Source)> {
    let (image, original_w, original_h) = decode_large(bytes, width, height)?;
    let (w, h) = (image.width(), image.height());
    let ratio = f64::from(width) / f64::from(height);
    let crop_w = w.min((f64::from(h) * ratio).round() as u32).max(1);
    let crop_h = h.min((f64::from(w) / ratio).round() as u32).max(1);
    let crop = image.crop_imm((w - crop_w) / 2, (h - crop_h) / 2, crop_w, crop_h);
    let mut out = Cursor::new(Vec::new());
    crop.thumbnail_exact(width, height)
        .write_to(&mut out, ImageFormat::Png)
        .ok()?;
    Some((out.into_inner(), Source::of(bytes, original_w, original_h)))
}
