//! Pictures people bring (pasted, sent, made by an agent, kept in the Library): drawn through one
//! cache that gives memory back.
//!
//! A picture drawn with GPUI's `img` is decoded to raw pixels and copied to the GPU, and neither
//! copy is freed until it's dropped by name: a 2880 × 1740 screenshot is 19 MB twice over, kept
//! for as long as the app runs. [`picture`] draws the same, but its pixels and its texture count
//! against [`BUDGET`]; once they're over it, the pictures that weren't on screen in the last
//! frame are given back, the least recently drawn first. One scrolled back into view shows its
//! loading state until it's decoded again: never a wrong or an empty picture.
//!
//! How it knows what's on screen: once over the budget, the next frame redraws every window in
//! full (cached views too), and each picture it draws is marked. The frame after it gives back
//! what wasn't marked. So nothing still on screen is freed, however a view caches its drawing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, App, Asset, Global, Image, ImageCacheError, ImageSource, ImgResourceLoader, IntoElement, RenderImage, Resource,
    Styled as _, StyledImage as _, Window, div, img,
};

use crate::ActiveTheme as _;

/// How many bytes of decoded pictures are kept off screen at most: about 20 pictures of a
/// conversation (each made at most 1120 px on its longest side) or two whole screenshots. Each
/// has its copy on the GPU as well. What's on screen is never given back, so a window full of
/// pictures may hold more while it shows them.
pub const BUDGET: usize = 96 << 20;

/// Where a picture's bytes come from.
#[derive(Clone)]
pub enum PictureSource {
    /// Bytes already read (a pasted or sent picture, one from another computer).
    Bytes(Arc<Image>),
    /// A file on this computer.
    File(Resource),
}

impl From<Arc<Image>> for PictureSource {
    fn from(image: Arc<Image>) -> Self {
        Self::Bytes(image)
    }
}

impl From<&Arc<Image>> for PictureSource {
    fn from(image: &Arc<Image>) -> Self {
        Self::Bytes(image.clone())
    }
}

impl From<PathBuf> for PictureSource {
    fn from(path: PathBuf) -> Self {
        Self::File(path.into())
    }
}

impl From<&Path> for PictureSource {
    fn from(path: &Path) -> Self {
        Self::File(path.to_path_buf().into())
    }
}

impl From<Arc<Path>> for PictureSource {
    fn from(path: Arc<Path>) -> Self {
        Self::File(path.into())
    }
}

impl PictureSource {
    fn key(&self) -> Key {
        match self {
            Self::Bytes(image) => Key::Bytes(image.id()),
            Self::File(resource) => Key::File(gpui::hash(resource)),
        }
    }

    fn load(&self, window: &mut Window, cx: &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            Self::Bytes(image) => window.use_asset::<Decode>(image, cx),
            Self::File(resource) => window.use_asset::<ImgResourceLoader>(resource, cx),
        }
    }

    fn forget(&self, cx: &mut App) {
        match self {
            Self::Bytes(image) => cx.remove_asset::<Decode>(image),
            Self::File(resource) => cx.remove_asset::<ImgResourceLoader>(resource),
        }
    }
}

/// Decodes a picture's bytes off the UI thread, as GPUI's `img` does, but in a cache entry this
/// module can give back.
enum Decode {}

impl Asset for Decode {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(source: Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { source.to_image_data(renderer).map_err(|error| ImageCacheError::Other(Arc::new(error))) }
    }
}

/// A picture to draw, filling what holds it (size and fit it as any `img`). While it's decoded,
/// the first time or again after it was given back, its place is a quiet tile.
pub fn picture(source: impl Into<PictureSource>, cx: &App) -> gpui::Img {
    let source = source.into();
    let fill = cx.theme().colors.sunken;
    let drawn = move |window: &mut Window, cx: &mut App| {
        let loaded = source.load(window, cx);
        used(&source, loaded.as_ref().and_then(|loaded| loaded.as_ref().ok()), window, cx);
        loaded
    };
    img(ImageSource::Custom(Arc::new(drawn))).with_loading(move || decoding_in(fill))
}

/// A picture's place while it's decoded: the quiet tile [`picture`] shows (for the gallery).
pub fn decoding(cx: &App) -> AnyElement {
    decoding_in(cx.theme().colors.sunken)
}

fn decoding_in(fill: gpui::Hsla) -> AnyElement {
    div().size_full().bg(fill).into_any_element()
}

/// One picture's place in the cache.
struct Entry {
    source: PictureSource,
    decoded: Option<Arc<RenderImage>>,
    bytes: usize,
    /// When it was last drawn (a count of draws), for giving back the least recent first.
    last: u64,
    /// The marking it was last drawn in (see the module's notes).
    marked: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Key {
    Bytes(u64),
    File(u64),
}

/// The pictures drawn and what they hold.
pub struct Pictures {
    entries: HashMap<Key, Entry>,
    budget: usize,
    held: usize,
    draws: u64,
    marking: u64,
    sweeping: bool,
}

impl Global for Pictures {}

impl Default for Pictures {
    fn default() -> Self {
        Self { entries: HashMap::new(), budget: BUDGET, held: 0, draws: 0, marking: 0, sweeping: false }
    }
}

impl Pictures {
    /// Bytes of decoded pictures held now.
    pub fn held(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |pictures| pictures.held)
    }

    /// How many pictures are decoded now.
    pub fn decoded(cx: &App) -> usize {
        cx.try_global::<Self>().map_or(0, |pictures| pictures.entries.values().filter(|entry| entry.decoded.is_some()).count())
    }

    /// Sets the budget (a test's, smaller than a real one).
    pub fn set_budget(budget: usize, cx: &mut App) {
        cx.default_global::<Self>().budget = budget;
    }

    /// The entries to give back now: not drawn in the last marking, the least recently drawn
    /// first, until what's held is three quarters of the budget (so it isn't over again at once).
    fn victims(&self) -> Vec<Key> {
        let mut unseen: Vec<(&Key, &Entry)> = self.entries.iter().filter(|(_, entry)| entry.marked < self.marking).collect();
        unseen.sort_by_key(|(_, entry)| entry.last);
        let target = self.budget / 4 * 3;
        let mut held = self.held;
        let mut victims = Vec::new();
        for (key, entry) in unseen {
            if held <= target {
                break;
            }
            held -= entry.bytes;
            victims.push(*key);
        }
        victims
    }
}

fn size_of(image: &RenderImage) -> usize {
    (0..image.frame_count()).filter_map(|frame| image.as_bytes(frame)).map(<[u8]>::len).sum()
}

/// Notes a picture drawn, and starts giving back once over the budget.
fn used(source: &PictureSource, decoded: Option<&Arc<RenderImage>>, window: &mut Window, cx: &mut App) {
    let pictures = cx.default_global::<Pictures>();
    pictures.draws += 1;
    let (draws, marking) = (pictures.draws, pictures.marking);
    let entry = pictures.entries.entry(source.key()).or_insert_with(|| Entry { source: source.clone(), decoded: None, bytes: 0, last: 0, marked: 0 });
    entry.last = draws;
    entry.marked = marking;
    if entry.decoded.is_none()
        && let Some(decoded) = decoded
    {
        entry.bytes = size_of(decoded);
        entry.decoded = Some(decoded.clone());
        pictures.held += entry.bytes;
    }
    if pictures.held > pictures.budget && !pictures.sweeping {
        pictures.sweeping = true;
        // The next frame redraws every window, marking each picture it draws; the one after
        // gives back the rest.
        window.on_next_frame(|window, cx| {
            cx.default_global::<Pictures>().marking += 1;
            cx.refresh_windows();
            window.on_next_frame(sweep);
        });
    }
}

/// Gives back what the last full frame didn't draw, while over the budget.
fn sweep(window: &mut Window, cx: &mut App) {
    let pictures = cx.default_global::<Pictures>();
    pictures.sweeping = false;
    let victims = pictures.victims();
    let gone: Vec<Entry> = victims.iter().filter_map(|key| pictures.entries.remove(key)).collect();
    for entry in &gone {
        pictures.held -= entry.bytes;
    }
    for entry in gone {
        entry.source.forget(cx);
        if let Some(decoded) = entry.decoded {
            cx.drop_image(decoded, Some(window));
        }
    }
}

#[cfg(test)]
#[path = "picture_tests.rs"]
mod tests;
