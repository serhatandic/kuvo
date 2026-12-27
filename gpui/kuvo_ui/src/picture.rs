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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gpui::{
    AnyElement, App, Asset, EntityId, Global, Image, ImageCacheError, ImageSource, ImgResourceLoader, IntoElement, RenderImage, Resource,
    Styled as _, StyledImage as _, Window, div, img,
};

use crate::ActiveTheme as _;

/// Room for eight 1120 × 700 conversation pictures, each with another copy on the GPU.
/// What's on screen is never given back, so a window full of pictures may hold more.
pub const BUDGET: usize = 24 << 20;

/// Tiny tiles and failed loads also need a limit.
const MAX_ENTRIES: usize = 512;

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

    fn decode(&self, cx: &mut App) -> gpui::Task<Loaded> {
        match self {
            Self::Bytes(image) => {
                let renderer = cx.svg_renderer();
                let image = image.clone();
                cx.background_executor().spawn(async move { image.to_image_data(renderer).map_err(Into::into) })
            }
            Self::File(resource) => {
                let load = ImgResourceLoader::load(resource.clone(), cx);
                cx.background_executor().spawn(load)
            }
        }
    }
}

/// A picture to draw, filling what holds it (size and fit it as any `img`). While it's decoded,
/// the first time or again after it was given back, its place is a quiet tile.
pub fn picture(source: impl Into<PictureSource>, cx: &App) -> gpui::Img {
    let source = source.into();
    let fill = cx.theme().colors.sunken;
    let drawn = move |window: &mut Window, cx: &mut App| draw(&source, window, cx);
    img(ImageSource::Custom(Arc::new(drawn))).with_loading(move || decoding_in(fill))
}

/// A picture's place while it's decoded: the quiet tile [`picture`] shows (for the gallery).
pub fn decoding(cx: &App) -> AnyElement {
    decoding_in(cx.theme().colors.sunken)
}

fn decoding_in(fill: gpui::Hsla) -> AnyElement {
    div().size_full().bg(fill).into_any_element()
}

type Loaded = Result<Arc<RenderImage>, ImageCacheError>;

enum State {
    Loading(HashSet<EntityId>),
    Ready(Loaded),
}

/// One picture's place in the cache. Keep only the result, not the original file as well.
struct Entry {
    state: State,
    /// A cache hit can come from a new view with the same image bytes.
    owners: smallvec::SmallVec<[Weak<Image>; 1]>,
    unused: bool,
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
        cx.try_global::<Self>().map_or(0, |pictures| pictures.entries.values().filter(|entry| matches!(entry.state, State::Ready(Ok(_)))).count())
    }

    /// At a page change the outgoing view can still be alive and the incoming
    /// pictures may still be on their way. Keep one return trip warm. A picture
    /// abandoned at two successive changes can give back both pixels and texture.
    pub fn leaving_page(window: &mut Window, cx: &mut App) {
        let pictures = cx.default_global::<Self>();
        let mut gone = Vec::new();
        pictures.entries.retain(|_, entry| {
            let abandoned = !entry.owners.is_empty() && entry.owners.iter().all(|owner| owner.strong_count() == 0);
            if abandoned && entry.unused && let State::Ready(result) = &entry.state {
                pictures.held -= entry.bytes;
                if let Ok(image) = result {
                    gone.push(image.clone());
                }
                return false;
            }
            entry.unused = abandoned;
            true
        });
        for image in gone {
            cx.drop_image(image, Some(window));
        }
    }

    /// Sets the budget (a test's, smaller than a real one).
    pub fn set_budget(budget: usize, cx: &mut App) {
        cx.default_global::<Self>().budget = budget;
    }

    /// The entries to give back now: not drawn in the last marking, the least recently drawn
    /// first, until what's held is three quarters of the budget (so it isn't over again at once).
    fn victims(&self) -> Vec<Key> {
        let mut unseen: Vec<(&Key, &Entry)> = self.entries.iter().filter(|(_, entry)| entry.marked < self.marking && matches!(entry.state, State::Ready(_))).collect();
        unseen.sort_by_key(|(_, entry)| entry.last);
        let target = if self.held > self.budget { self.budget / 4 * 3 } else { self.budget };
        let mut held = self.held;
        let mut victims = Vec::new();
        for (key, entry) in unseen {
            if held <= target && self.entries.len() - victims.len() <= MAX_ENTRIES {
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

/// Own the load here. A row can scroll away before the decode finishes, in which case
/// a result left in GPUI's asset cache would never be drawn again to count its bytes.
fn draw(source: &PictureSource, window: &mut Window, cx: &mut App) -> Option<Loaded> {
    let key = source.key();
    let owner = match source {
        PictureSource::Bytes(image) => Some(Arc::downgrade(image)),
        PictureSource::File(_) => None,
    };
    let pictures = cx.default_global::<Pictures>();
    pictures.draws += 1;
    let (last, marked) = (pictures.draws, pictures.marking);
    if let Some(entry) = pictures.entries.get_mut(&key) {
        if let Some(owner) = owner && !entry.owners.iter().any(|was| was.ptr_eq(&owner)) {
            entry.owners.retain(|was| was.strong_count() > 0);
            entry.owners.push(owner);
        }
        entry.unused = false;
        entry.last = last;
        entry.marked = marked;
        match &mut entry.state {
            State::Loading(views) => {
                views.insert(window.current_view());
                return None;
            }
            State::Ready(result) => {
                let result = result.clone();
                trim(window, cx);
                return Some(result);
            }
        }
    }

    let state = State::Loading(HashSet::from([window.current_view()]));
    pictures.entries.insert(key, Entry { state, owners: owner.into_iter().collect(), unused: false, bytes: 0, last, marked });
    let task = source.decode(cx);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let pictures = cx.global_mut::<Pictures>();
            // Only completed entries are eligible for eviction.
            let entry = pictures.entries.get_mut(&key).expect("pending picture");
            entry.bytes = result.as_ref().map_or(0, |image| size_of(image));
            pictures.held += entry.bytes;
            if let State::Loading(views) = std::mem::replace(&mut entry.state, State::Ready(result)) {
                for view in views {
                    cx.notify(view);
                }
            }
            let _ = handle.update(cx, |_, window, cx| trim(window, cx));
        });
    }).detach();
    None
}

fn trim(window: &mut Window, cx: &mut App) {
    let pictures = cx.global_mut::<Pictures>();
    if !pictures.sweeping && (pictures.held > pictures.budget || pictures.entries.len() > MAX_ENTRIES) {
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
        if let State::Ready(Ok(decoded)) = entry.state {
            cx.drop_image(decoded, Some(window));
        }
    }
}

#[cfg(test)]
#[path = "picture_tests.rs"]
mod tests;
