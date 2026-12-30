//! Pictures in a conversation, drawn as 0.7 drew them: a message of yours shows the pictures it
//! carried under its words, a step that made, showed or took a picture to show you shows it large
//! in the flow, its caption under it; each opens larger over the conversation, among every picture
//! of it (← and →, Escape closes). Which pictures those are is `kuvo_box::pictures`' (as
//! KuvoClient's `ConversationPictures`); their bytes come with the message, or from the computer
//! the conversation runs on (`kuvo/file`), never by a path on this one.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Image, ImageFormat, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    StyledImage as _, Window, div, px,
};
use kuvo_box::BoxClient;
use kuvo_box::pictures::{self, PICTURE_MOST, THUMB_SIDE, Picture, Source};
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize, theme::{radius, space}};

/// What's been read of a picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    Reading,
    /// Back on a page whose pixels were released. Keep its previous layout.
    Rereading { width: u32, height: u32 },
    /// A scaled file from another computer. Only the viewer's original can be copied or saved.
    Preview { thumb: Arc<Image>, width: u32, height: u32, size: u64 },
    /// `thumb`: the same, made small once as it was read (where it's large), for drawing it in the
    /// conversation; `image` whole, for the viewer.
    Shown { image: Arc<Image>, thumb: Arc<Image>, width: u32, height: u32 },
    /// The file is no longer on disk (`Error::NotFound`): calm missing state, no retry.
    Missing,
    /// It couldn't be read (`again`: trying again may bring it), or isn't a kind that shows here.
    Failed { why: String, again: bool },
}

impl Read {
    pub fn file_size(&self) -> Option<u64> {
        match self {
            Self::Shown { image, .. } => Some(image.bytes().len() as u64),
            Self::Preview { size, .. } => Some(*size),
            _ => None,
        }
    }
}

const COULDNT: &str = "Couldn’t load this image.";

fn failed(again: bool) -> Read {
    Read::Failed { why: if again { COULDNT.into() } else { "This kind of image can’t be shown here.".into() }, again }
}

/// What a conversation has read of its pictures, by their ids, the pictures of the row being drawn
/// (found once as it changed, not at each drawing), and how one opens.
#[derive(Clone)]
pub struct Looks<'a> {
    pub read: &'a HashMap<String, Read>,
    /// Whether the view reads the pictures its words name. Where it doesn't, one shows as its
    /// words, never as on its way.
    pub reads: bool,
    pub shown: &'a [Picture],
    pub open: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// Reads one that couldn't be read again, by its source's key.
    pub again: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// Files shown via `kuvo_show_file` in this row, adapted to pure view-models.
    pub files: &'a [crate::shown_files::ViewModel],
    pub file_actions: crate::shown_files::Actions,
    /// The Work Queue items the conversation names, drawn as chips (none: as written).
    pub items: Option<Rc<crate::queue::chat_references::Items>>,
    /// What the conversation's boxes said of the files its messages carry (their tiles).
    pub previews: Option<&'a crate::composer::tiles::Previews>,
    /// The files you sent from here that the row's message came without (still on this computer).
    pub kept: &'a [kuvo_box::attachments::Carried],
    /// Brings a step into view as the keyboard reaches it.
    pub reach: Option<kuvo_ui::chat_list::OnReach>,
    /// The list the row is in, which brings what's opened in it into view.
    pub list: Option<kuvo_ui::chat_list::ChatListState>,
}

impl Looks<'static> {
    /// None read, and nothing opens (where a view draws no pictures yet).
    pub fn none() -> Looks<'static> {
        static EMPTY: std::sync::LazyLock<HashMap<String, Read>> = std::sync::LazyLock::new(HashMap::new);
        Looks {
            read: &EMPTY,
            reads: false,
            shown: &[],
            open: Rc::new(|_, _, _| {}),
            again: Rc::new(|_, _, _| {}),
            files: &[],
            file_actions: crate::shown_files::Actions::none(),
            reach: None,
            list: None,
            items: None,
            previews: None,
            kept: &[],
        }
    }
}

/// A picture's bytes, read where they are: in the message, or from the conversation's computer.
/// Then what it is, and how large, for drawing it. Off the UI thread.
pub fn read(client: &BoxClient, source: &Source) -> Read {
    let bytes = match source {
        Source::Inline(data) => match data.encoded().and_then(pictures::inline_bytes) {
            Some(bytes) => bytes,
            None => return failed(false),
        },
        // Yours, sent from here: read where you sent it from.
        Source::Local(path) => match std::fs::metadata(path) {
            Ok(meta) if meta.len() as usize > PICTURE_MOST => return Read::Failed { why: "This image is too large to show here.".into(), again: false },
            Ok(_) => match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Read::Missing,
                Err(_) => return failed(true),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Read::Missing,
            Err(_) => return failed(true),
        },
        Source::File(uri) => return match client.picture_original(uri, PICTURE_MOST) {
            Ok(bytes) => shown(bytes),
            Err(error) => file_error(error),
        },
    };
    let tile = matches!(source, Source::Inline(data) if matches!(**data, pictures::Inline::Attached { .. }));
    shown_for(bytes, tile)
}

/// In the flow and filmstrip, request only the pixels used there.
pub fn preview(client: &BoxClient, source: &Source) -> Read {
    match source {
        Source::File(uri) => read_file_changed(client, uri, PICTURE_MOST, None).expect("a first read"),
        _ => read(client, source),
    }
}

pub fn viewer_loader(client: BoxClient, source: Source) -> crate::image_viewer::Loader {
    Arc::new(move |active| if active { read(&client, &source) } else { preview(&client, &source) })
}

fn file_error(error: kuvo_box::Error) -> Read {
    match error {
        kuvo_box::Error::NotFound => Read::Missing,
        error if error.status() == Some(413) => Read::Failed { why: "This image is too large to show here.".into(), again: false },
        _ => failed(true),
    }
}

/// A file tab can ask again without decoding or drawing unchanged pixels.
pub fn read_file_changed(client: &BoxClient, uri: &str, max: usize, before: Option<&Read>) -> Option<Read> {
    let read = match client.picture_preview(uri, max) {
        Ok(picture) => {
            let bytes = picture.bytes;
            if let Some(source) = picture.source {
                let (width, height, size) = (source.width, source.height, source.size);
                if matches!(before, Some(Read::Preview { thumb, width: w, height: h, size: n })
                    if (*w, *h, *n) == (width, height, size) && thumb.bytes == bytes)
                {
                    return None;
                }
                match format_of(&bytes) {
                    Some(format) => Read::Preview { thumb: Arc::new(Image::from_bytes(format, bytes)), width, height, size },
                    None => failed(false),
                }
            } else {
                if matches!(before, Some(Read::Shown { image, .. }) if image.bytes == bytes) {
                    return None;
                }
                shown(bytes)
            }
        }
        Err(error) => file_error(error),
    };
    (before != Some(&read)).then_some(read)
}

/// Whether two sources are the same place to read a picture from (a message's own bytes are the
/// same for as long as it has that id, so they aren't compared: a photo's are megabytes).
pub fn same_place(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Inline(_), Source::Inline(_)) => true,
        (Source::File(a), Source::File(b)) => a == b,
        (Source::Local(a), Source::Local(b)) => a == b,
        _ => false,
    }
}

/// Bytes as a picture to draw, by what they are (whatever the name says).
pub fn shown(bytes: Vec<u8>) -> Read {
    shown_for(bytes, false)
}

fn shown_for(bytes: Vec<u8>, tile: bool) -> Read {
    let Some(format) = format_of(&bytes) else { return failed(false) };
    let size = if format == ImageFormat::Svg {
        Some((512, 512))
    } else {
        image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok().and_then(|reader| reader.into_dimensions().ok())
    };
    match size {
        Some((width, height)) if width > 0 && height > 0 => {
            // A small original already doubles as the viewer's decoded image. Keep
            // that instant open. Where we already make a preview, match its use.
            let side = if tile && width.max(height) > THUMB_SIDE {
                // Cover the tile at 3x even for a tall or wide crop.
                let scale = (crate::composer::tiles::TILE / width as f32).max(crate::composer::tiles::PREVIEW / height as f32);
                ((width.max(height) as f32 * scale * 3.).ceil() as u32).min(THUMB_SIDE)
            } else {
                THUMB_SIDE
            };
            let thumb = thumbnail(format, &bytes, width, height, side).map(Arc::new);
            let image = Arc::new(Image::from_bytes(format, bytes));
            Read::Shown { thumb: thumb.unwrap_or_else(|| image.clone()), image, width, height }
        }
        _ => failed(false),
    }
}

/// Bytes as a small picture for a tile (the Library's grid), its longest side at most `side`:
/// made small once, off the UI thread, so a grid of pictures doesn't keep each whole. None for
/// bytes that aren't a picture.
pub fn small(bytes: Vec<u8>, side: u32) -> Option<Arc<Image>> {
    let format = format_of(&bytes)?;
    let (width, height) = if format == ImageFormat::Svg {
        (side, side)
    } else {
        image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?.into_dimensions().ok()?
    };
    if width == 0 || height == 0 {
        return None;
    }
    Some(Arc::new(thumbnail(format, &bytes, width, height, side).unwrap_or_else(|| Image::from_bytes(format, bytes))))
}

/// Use the owner's same filter, orientation and encoding for a picture already here.
fn thumbnail(format: ImageFormat, bytes: &[u8], width: u32, height: u32, side: u32) -> Option<Image> {
    if width.max(height) <= side || matches!(format, ImageFormat::Svg | ImageFormat::Gif) {
        return None;
    }
    let (bytes, _, _, _) = pictures::thumbnail(bytes, side)?;
    Some(Image::from_bytes(format_of(&bytes)?, bytes))
}

fn format_of(bytes: &[u8]) -> Option<ImageFormat> {
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    Some(if starts(b"\x89PNG") {
        ImageFormat::Png
    } else if starts(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else if starts(b"GIF8") {
        ImageFormat::Gif
    } else if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ImageFormat::Webp
    } else if starts(b"BM") {
        ImageFormat::Bmp
    } else if starts(b"II*\0") || starts(b"MM\0*") {
        ImageFormat::Tiff
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
        if head.contains("<svg") { ImageFormat::Svg } else { return None }
    })
}

/// `width` × `height` fitted within `most_w` × `most_h`, never larger than it is.
pub fn fitted(width: u32, height: u32, most_w: f32, most_h: f32) -> (f32, f32) {
    let (w, h) = (width as f32, height as f32);
    let scale = (most_w / w).min(most_h / h).min(1.);
    ((w * scale).max(1.), (h * scale).max(1.))
}

/// A picture in a conversation, fitted within `most_w` × `most_h`: drawn once read, a quiet tile
/// while it's read or where it can't be (saying why), and its caption under it. Click opens it.
pub fn picture(picture: &Picture, most_w: f32, most_h: f32, looks: &Looks, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = picture.id.clone();
    let open = looks.open.clone();
    let name = picture.name.clone().unwrap_or_else(|| "Picture".into());
    let selector = format!("picture-{}", picture.id);
    let body: AnyElement = match looks.read.get(picture.id.as_str()) {
        Some(Read::Shown { thumb, width, height, .. } | Read::Preview { thumb, width, height, .. }) => {
            let (w, h) = fitted(*width, *height, most_w, most_h);
            div()
                .id(SharedString::from(format!("picture-{}", picture.id)))
                .debug_selector(move || selector)
                .w(px(w))
                .h(px(h))
                .cursor_pointer()
                .on_click(move |_, window, cx| open(&id, window, cx))
                .child(drawn(thumb.clone(), cx))
                .into_any_element()
        }
        Some(Read::Rereading { width, height }) => {
            let (w, h) = fitted(*width, *height, most_w, most_h);
            div().debug_selector(move || selector).w(px(w)).h(px(h)).child(kuvo_ui::picture::decoding(cx)).into_any_element()
        }
        read => {
            let (w, h) = (most_w.min(240.), most_h.min(140.));
            let named = |words: &str| picture.name.as_ref().map_or_else(|| words.to_owned(), |name| format!("{name}\n{words}"));
            let (retry, key) = (looks.again.clone(), picture.id.as_str().to_owned());
            let piece_id = SharedString::from(format!("picture-tile-{}", picture.id));
            let state: AnyElement = match read {
                // Non-show_file pictures (e.g. a phone photo not yet on disk) keep Try Again.
                // (Named, as a file that can't be drawn here is still what was sent: a HEIC photo.)
                Some(Read::Missing) | Some(Read::Failed { .. }) => {
                    let (why, again) = match read {
                        Some(Read::Failed { why, again }) => (why.clone(), *again),
                        _ => ("Couldn’t read it".to_owned(), true),
                    };
                    let failed = kuvo_ui::CouldntLoad::new(piece_id, named(&why)).icon(IconName::Image).tile();
                    if again {
                        failed.on_retry(move |_, window, cx| retry(&key, window, cx)).into_any_element()
                    } else {
                        failed.into_any_element()
                    }
                }
                _ => kuvo_ui::LoadingLabel::new(SharedString::from(format!("reading-{}", picture.id)), name).tile().into_any_element(),
            };
            div().debug_selector(move || selector).w(px(w)).h(px(h)).child(state).into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(space::S1)
        .child(body)
        .children(picture.caption.clone().map(|caption| div().max_w(px(most_w)).text_ui(TypeSize::Small).text_color(c.text_muted).child(caption)))
        .into_any_element()
}

/// A picture's own corners: light, with nothing around it (no frame, so no edge shows past it).
const CORNERS: gpui::Pixels = radius::NAV;
/// How tall a picture in the flow is drawn at most: one alone, and each of several in a row.
const TALLEST: (f32, f32) = (480., 320.);
/// How short one of several in a row may get before the row stacks it under the others, and how
/// narrow.
const SHORTEST: f32 = 110.;
const NARROWEST: f32 = 130.;

/// A picture drawn whole, filling what holds it (shaped as the picture is), its corners rounded.
fn drawn(thumb: Arc<Image>, cx: &App) -> AnyElement {
    kuvo_ui::picture(thumb, cx).size_full().rounded(CORNERS).object_fit(ObjectFit::Cover).into_any_element()
}

/// A read picture in the flow, shaped as it is and as wide as the room allows; a click opens it.
pub fn in_flow(id: &str, thumb: Arc<Image>, width: u32, height: u32, open: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> Flowed {
    let selector = format!("picture-{id}");
    let body = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .w_full()
        .aspect_ratio(width as f32 / height as f32)
        .cursor_pointer()
        .on_click(move |_, window, cx| open(window, cx))
        .child(drawn(thumb, cx))
        .into_any_element();
    Flowed { key: id.to_owned(), shape: Shape::Picture { width, height }, body, caption: None }
}

/// Use the same row width and aspect ratio as the picture being fetched again.
pub(crate) fn rereading(id: &str, width: u32, height: u32, cx: &App) -> Flowed {
    let selector = format!("picture-{id}");
    let body = div().debug_selector(move || selector).w_full().aspect_ratio(width as f32 / height as f32)
        .child(kuvo_ui::picture::decoding(cx)).into_any_element();
    Flowed { key: id.to_owned(), shape: Shape::Picture { width, height }, body, caption: None }
}

/// How a piece of the flow takes its room.
pub enum Shape {
    /// A picture: its width shared with the others in its row by its shape, so they're all as tall.
    Picture { width: u32, height: u32 },
    /// A tile of its own fixed width (one being read, or one that can't be shown).
    Tile { width: f32 },
}

/// A piece of a row of pictures: what draws it, its shape, and its caption under it.
pub struct Flowed {
    /// Its picture's id (its caption's selector).
    pub key: String,
    pub shape: Shape,
    pub body: AnyElement,
    pub caption: Option<String>,
}

/// Pictures in the conversation's flow, each drawn at its own shape with nothing around it: one as
/// large as the conversation's width allows (never larger than it is, nor taller than `TALLEST`),
/// several sharing a row's width by their shapes so they're as tall as each other, stacking onto
/// another row where they'd get too small to read. Each caption sits just under its picture.
pub fn flow(list: Vec<Flowed>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let tallest = if list.len() == 1 { TALLEST.0 } else { TALLEST.1 };
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(space::S3)
        .children(list.into_iter().map(|each| {
            let piece = div().flex().flex_col().gap(space::S1);
            let piece = match each.shape {
                Shape::Picture { width, height } => {
                    let shape = width as f32 / height as f32;
                    let most = (width as f32).min(tallest * shape);
                    piece.flex_basis(px(0.)).flex_grow(shape).min_w(px((shape * SHORTEST).max(NARROWEST).min(most))).max_w(px(most))
                }
                Shape::Tile { width } => piece.flex_none().w(px(width)),
            };
            let selector = format!("shown-caption-{}", each.key);
            piece.child(each.body).children(each.caption.map(|caption| div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(caption)))
        }))
        .into_any_element()
}

/// Pictures an agent made or took, in the flow: each read one at its own shape, the others as
/// `picture` draws them while they're read or where they can't be.
pub fn pictures(list: &[Picture], one: (f32, f32), many: (f32, f32), looks: &Looks, cx: &App) -> AnyElement {
    let (most_w, most_h) = if list.len() == 1 { one } else { many };
    let pieces = list.iter().map(|each| match looks.read.get(each.id.as_str()) {
        Some(Read::Shown { thumb, width, height, .. } | Read::Preview { thumb, width, height, .. }) => {
            let (id, open) = (each.id.clone(), looks.open.clone());
            let mut piece = in_flow(&each.id, thumb.clone(), *width, *height, move |window, cx| open(&id, window, cx), cx);
            piece.caption = each.caption.clone();
            piece
        }
        Some(Read::Rereading { width, height }) => {
            let mut piece = rereading(&each.id, *width, *height, cx);
            piece.caption = each.caption.clone();
            piece
        }
        _ => Flowed { key: each.id.clone(), shape: Shape::Tile { width: most_w.min(240.) }, body: picture(each, most_w, most_h, looks, cx), caption: None },
    });
    flow(pieces.collect(), cx)
}

/// The pictures written in a step's words (`![alt](url)`), block `n` of step `step`, that can be
/// read: in the reply itself, or a file on the conversation's computer.
pub fn in_words(step: &str, n: usize, text: &str) -> Vec<Picture> {
    kuvo_ui::markdown::images(text).iter().enumerate().filter_map(|(at, url)| pictures::of_address(format!("{step}:{n}~{at}"), url, "")).collect()
}

/// What draws the pictures in a step's words (block `n` of `step`): each read one as a picture,
/// fitted to `most`; a web address as a row that opens it in your browser; anything else as its words.
pub fn words_pictures(step: &str, n: usize, text: &str, most: (f32, f32), looks: &Looks) -> kuvo_ui::markdown::Pictures {
    let urls = kuvo_ui::markdown::images(text);
    let read: HashMap<String, Read> = in_words(step, n, text).iter().filter_map(|picture| looks.read.get(picture.id.as_str()).map(|read| (picture.id.clone(), read.clone()))).collect();
    let (open, again, step, reads) = (looks.open.clone(), looks.again.clone(), step.to_owned(), looks.reads);
    Rc::new(move |url: &str, alt: &str, cx: &App| {
        let at = urls.iter().position(|each| each == url).unwrap_or(0);
        if reads && let Some(mut found) = pictures::of_address(format!("{step}:{n}~{at}"), url, alt) {
            if alt.is_empty() {
                found.name = None;
            }
            let looks = Looks {
                read: &read,
                reads,
                shown: &[],
                open: open.clone(),
                again: again.clone(),
                files: &[],
                file_actions: crate::shown_files::Actions::none(),
                items: None,
                previews: None,
                kept: &[],
                reach: None,
                list: None,
            };
            return picture(&found, most.0, most.1, &looks, cx);
        }
        let c = &cx.theme().colors;
        let words = match alt {
            "" if url.starts_with("data:") => "Picture".to_owned(),
            "" => url.to_owned(),
            alt => alt.to_owned(),
        };
        if url.starts_with("https://") || url.starts_with("http://") {
            let address = url.to_owned();
            return div()
                .id(SharedString::from(format!("web-picture-{step}-{n}-{at}")))
                .flex()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Small)
                .text_color(c.accent_text)
                .cursor_pointer()
                .child(Icon::new(IconName::Image).size(IconSize::Nav).color(c.accent_text))
                .child(words)
                .on_click(move |_, _, cx| kuvo_ui::links::open(&address, kuvo_ui::links::Place::Conversation, cx))
                .into_any_element();
        }
        div().text_color(c.text_muted).child(words).into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        if alpha {
            image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        } else {
            image::RgbImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        }
        out.into_inner()
    }

    /// A screenshot of a large screen is drawn in the conversation from a small copy made as it's
    /// read (its shape kept), and opens whole; a small one is drawn as it is.
    #[test]
    fn a_large_picture_is_drawn_from_a_small_copy_and_opens_whole() {
        let Read::Shown { image, thumb, width, height } = shown(png(2880, 1800, false)) else { panic!("read") };
        assert_eq!((width, height), (2880, 1800));
        assert_eq!(image.format(), ImageFormat::Png);
        assert_eq!(thumb.format(), ImageFormat::Jpeg, "nothing shows through it");
        let small = image::load_from_memory(thumb.bytes()).unwrap();
        assert_eq!((small.width(), small.height()), (1120, 700));
        let Read::Shown { thumb, .. } = shown(png(3000, 600, true)) else { panic!("read") };
        assert_eq!(thumb.format(), ImageFormat::Png, "one that shows through keeps it");
        let Read::Shown { image, thumb, .. } = shown(png(400, 300, false)) else { panic!("read") };
        assert!(Arc::ptr_eq(&image, &thumb), "small already");
    }
}
