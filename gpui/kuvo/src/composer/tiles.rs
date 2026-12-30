//! What goes with a message, over its field: every attachment the same tile (#5269), an 88 px tile
//! with a 60 px preview the box that has the file made (a picture, a PDF's first page, a text's
//! first lines in small mono, a sheet's first cells, else its kind's mark), its name under it and
//! its kind and size under that, × in the corner. Many keep to one row that scrolls sideways. The
//! conversation's composer and a side chat's draw theirs so, and a sent message the same tile (no ×)
//! over its bubble, in a row that wraps (#5555); the app draws only what the box said.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Image, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::attachments::{Carried, How, Tile, TileKind};
use crate::pictures::{Looks, Read};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, ScrollsSideways as _, StyledType, TypeSize,
    theme::{MONO_FONT, radius, space},
};

/// A tile's width, and its preview's height.
pub const TILE: f32 = 88.;
pub(crate) const PREVIEW: f32 = 60.;
const TILE_GAP: gpui::Pixels = px(3.);
const NAME_INSET: gpui::Pixels = px(1.);

/// What's known of each attachment's tile, by its path: what its box said, and its preview's
/// picture once read.
#[derive(Default)]
pub struct Previews {
    said: HashMap<PathBuf, Tile>,
    pictures: HashMap<PathBuf, Arc<Image>>,
    asked: HashMap<PathBuf, String>,
    /// Files whose box was asked for their tiles (by a conversation, for what it shows sent).
    requested: HashSet<PathBuf>,
    /// Sent files that couldn't be read or opened: gone, or their computer didn't answer.
    trouble: HashMap<PathBuf, Trouble>,
    /// Files whose box has no small picture of them to give, or didn't answer.
    without: HashSet<PathBuf>,
}

/// What went wrong with a sent file, said on its tile as a picture's is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// It's no longer there.
    Missing,
    /// It couldn't be opened: why, in plain words, and whether trying again may help (its computer
    /// didn't answer) or not (nothing here opens it).
    Failed { why: String, again: bool },
}

impl Previews {
    pub fn tile(&self, path: &Path) -> Option<&Tile> {
        self.said.get(path)
    }

    /// What went wrong with `path`, sent, where something did.
    pub fn trouble(&self, path: &Path) -> Option<&Trouble> {
        self.trouble.get(path)
    }

    /// Says what went wrong with `path` (none: nothing, as it opened).
    pub fn set_trouble(&mut self, path: PathBuf, trouble: Option<Trouble>, cx: &mut Context<Self>) {
        let changed = match trouble {
            Some(trouble) => self.trouble.insert(path, trouble.clone()) != Some(trouble),
            None => self.trouble.remove(&path).is_some(),
        };
        if changed {
            cx.notify();
        }
    }

    /// The preview's picture of `path`, once read.
    pub fn picture(&self, path: &Path) -> Option<&Arc<Image>> {
        self.pictures.get(path)
    }

    /// Whether a picture's tile is drawn from its box's small picture of it: not where that's known
    /// to be missing, and the picture is read whole for its tile.
    pub fn has_small(&self, client: &BoxClient, path: &Path) -> bool {
        client.advertises(kuvo_box::attachments::PREVIEW_FEATURE) && !self.without.contains(path)
    }

    /// What `path`'s box said of it; its preview's picture read from there, where it has one.
    pub fn take(&mut self, path: PathBuf, tile: Tile, client: &BoxClient, cx: &mut Context<Self>) {
        let address = tile.preview.picture.clone();
        self.trouble.remove(&path);
        self.said.insert(path.clone(), tile);
        cx.notify();
        let Some(address) = address else {
            self.without.insert(path);
            return;
        };
        if self.asked.get(&path) == Some(&address) {
            return;
        }
        self.asked.insert(path.clone(), address.clone());
        let client = client.clone();
        let read = cx.background_executor().spawn(async move {
            client.attachment_picture(&address).ok().and_then(|(bytes, _)| crate::pictures::small(bytes, (TILE * 3.) as u32))
        });
        cx.spawn(async move |this, cx| {
            let picture = read.await;
            this.update(cx, |this, cx| {
                match picture {
                    Some(picture) => {
                        this.pictures.insert(path, picture);
                    }
                    None => {
                        this.without.insert(path);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `paths`' tiles, as `client`'s box says them (one on this computer, which has them): for a
    /// view that names nothing in its words (a side chat).
    pub fn read(&mut self, client: &BoxClient, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !client.here() {
            return;
        }
        self.read_on(client, paths, cx);
    }

    /// `paths`' tiles, as `client`'s box says them, each asked once: the files a sent message
    /// carries, which are on its conversation's computer.
    pub fn read_new(&mut self, client: &BoxClient, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // (Not marked asked until its box can be asked: one not answering yet is asked later.)
        if !client.advertises(kuvo_box::attachments::PREVIEW_FEATURE) {
            return;
        }
        let new = paths.into_iter().filter(|path| !self.said.contains_key(path) && self.requested.insert(path.clone())).collect();
        self.read_on(client, new, cx);
    }

    fn read_on(&mut self, client: &BoxClient, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || !client.advertises(kuvo_box::attachments::PREVIEW_FEATURE) {
            return;
        }
        let asked = client.clone();
        let read = cx.background_executor().spawn(async move { paths.into_iter().map(|path| { let said = asked.attachment_tile(&path, &[]); (path, said) }).collect::<Vec<_>>() });
        let client = client.clone();
        cx.spawn(async move |this, cx| {
            let tiles = read.await;
            this.update(cx, |this, cx| {
                for (path, said) in tiles {
                    match said {
                        Ok(tile) => this.take(path, tile, &client, cx),
                        // (Its box didn't answer: asked again next time; one that's gone, not, and
                        // its tile says so.)
                        Err(kuvo_box::Error::NotFound) => {
                            this.trouble.insert(path, Trouble::Missing);
                            cx.notify();
                        }
                        Err(_) => {
                            this.requested.remove(&path);
                            if this.without.insert(path) {
                                cx.notify();
                            }
                        }
                    }
                }
            })
            .ok();
        })
        .detach();
    }

}

/// The tiles for `attached`, in order, each opening as pictures do (the Stage viewer) or in its
/// own app, × taking it off (`detach`). None with nothing attached.
pub fn strip<V: 'static>(
    attached: &[PathBuf],
    previews: &Entity<Previews>,
    client: &BoxClient,
    return_focus: FocusHandle,
    detach: impl Fn(&mut V, usize, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    if attached.is_empty() {
        return None;
    }
    let pictures: Vec<PathBuf> = attached.iter().filter(|path| super::is_picture(path)).cloned().collect();
    let shown: Vec<(Option<Tile>, Option<Arc<Image>>)> = {
        let previews = previews.read(cx);
        attached.iter().map(|path| (previews.said.get(path).cloned(), previews.pictures.get(path).cloned())).collect()
    };
    let tiles: Vec<AnyElement> = attached
        .iter()
        .enumerate()
        .map(|(at, path)| {
            let detach = detach.clone();
            let remove = cx.listener(move |this: &mut V, _: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                detach(this, at, cx);
            });
            let open: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)> = if super::is_picture(path) {
                let (gallery, at_picture) = (pictures.clone(), pictures.iter().position(|each| each == path).unwrap_or(0));
                let (client, return_focus) = (client.clone(), return_focus.clone());
                Box::new(move |_, window, cx| open_pictures(&gallery, at_picture, &client, &return_focus, window, cx))
            } else {
                // (Shown in the Finder, never opened: a script or an installer would run.)
                let path = path.clone();
                Box::new(move |_, _, cx| cx.reveal_path(&path))
            };
            let (said, picture) = shown[at].clone();
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let face = Face { at, name, picture_kind: super::is_picture(path), local: Some(path.clone()), said, picture, trouble: None };
            tile(face, Some(open), Some(Box::new(remove)), cx)
        })
        .collect();
    // Reserve both caption lines even while the previews are still loading. Only the
    // viewport shrinks when the count is needed, so the last × can scroll clear of it.
    let height = px(PREVIEW) + NAME_INSET + (TILE_GAP + TypeSize::Caption.line_height()) * 2.;
    let count = tiles.len();
    let width = px(TILE) * count as f32 + space::S2 * (count - 1) as f32;
    Some(
        gpui::container_query(move |size, _, _| {
            div()
                .debug_selector(|| "attachments".into())
                .size_full()
                .flex()
                .gap(space::S2)
                .child(
                    div()
                        .id("attachment-tiles")
                        .debug_selector(|| "attachment-tiles".into())
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .gap(space::S2)
                        .children(tiles)
                        .sideways()
                        .with_wheel(),
                )
                .when(width > size.width, |row| {
                    row.child(div().flex_none().flex().items_center().h(px(PREVIEW)).child(
                        kuvo_ui::Chip::new("attachments-count", format!("{count} files")).pill().quiet(),
                    ))
                })
        })
        .flex_none()
        .h(height)
        .into_any_element(),
    )
}

/// The Stage viewer, over every picture attached, at the one clicked.
fn open_pictures(gallery: &[PathBuf], at: usize, client: &BoxClient, return_focus: &FocusHandle, window: &mut Window, cx: &mut App) {
    let items: Vec<crate::image_viewer::ViewerItem> = gallery
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let (load_path, load_client) = (path.clone(), client.clone());
            crate::image_viewer::ViewerItem {
                id: format!("attachment-{i}-{}", path.display()),
                name: path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Attachment".into()),
                caption: None,
                source_tag: "Attachment".into(),
                local_path: Some(path.clone()),
                read: crate::pictures::Read::Reading,
                wakes: None,
                loader: Some(Arc::new(move |_| crate::pictures::read(&load_client, &kuvo_box::pictures::Source::Local(load_path.clone())))),
            }
        })
        .collect();
    crate::image_viewer::open(crate::image_viewer::OpenRequest { items, active: at, return_focus: Some(return_focus.clone()), on_change: None }, window, cx);
}

/// A name as a tile's caption says it: cut once, in its middle, to what fits the tile's width
/// ("Pasted….46.png"), so its end isn't cut again; whole where it fits. Its tooltip says it whole.
pub fn caption(name: &str, cx: &App) -> String {
    kuvo_ui::middle_cut_to_fit(name, px(TILE), TypeSize::Caption.size(), cx)
}

/// What a tile draws: its place among the tiles around it (`at`, the number its parts' selectors
/// and its element carry), what's known of its file, and its name until its box says it.
pub struct Face {
    pub at: usize,
    pub name: String,
    /// A picture, by its name, whether its box has said so or not.
    pub picture_kind: bool,
    /// Where the file is on this computer, to draw a picture from it before its box says a preview.
    pub local: Option<PathBuf>,
    pub said: Option<Tile>,
    pub picture: Option<Arc<Image>>,
    /// What went wrong reading it, in place of its kind and size ("Try Again", "Not found").
    pub trouble: Option<(String, SharedString)>,
}

/// What a tile does when it's clicked.
pub type Open = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

/// One attachment's tile: the composer's (× taking it off, `remove`) and a sent message's alike.
/// `open`: none for one that has nothing to open (no pointer over it).
pub fn tile(face: Face, open: Option<Open>, remove: Option<Open>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let Face { at, name, said, .. } = &face;
    let at = *at;
    let name = said.as_ref().map(|tile| tile.name.clone()).unwrap_or_else(|| name.clone());
    let detail = face.trouble.as_ref().map(|(short, _)| short.clone()).or_else(|| said.as_ref().map(Tile::detail));
    let tip: SharedString = match (&face.trouble, &detail) {
        (Some((_, why)), _) => format!("{name}\n{why}").into(),
        (None, Some(detail)) => format!("{name}\n{detail}").into(),
        (None, None) => name.clone().into(),
    };
    let preview = div()
        .relative()
        .w_full()
        .h(px(PREVIEW))
        .rounded(radius::NAV)
        .overflow_hidden()
        .border_1()
        .border_color(c.border)
        .bg(c.sunken)
        .child(preview_of(&face, cx))
        .children(remove.map(|remove| {
            div()
                .id(("detach", at))
                .debug_selector(move || format!("detach-{at}"))
                .absolute()
                .top(px(3.))
                .right(px(3.))
                .rounded(radius::PILL)
                .bg(c.elevated)
                .border_1()
                .border_color(c.border)
                .cursor_pointer()
                .on_click(remove)
                .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Remove").build(cx))
                .child(Icon::new(IconName::Close).size(IconSize::XSmall).color(c.text_muted))
        }));
    let selector = format!("attached-{at}");
    let named = format!("attached-name-{name}");
    div()
        .id(("attached", at))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE))
        .flex()
        .flex_col()
        .gap(TILE_GAP)
        .when_some(open, |d, open| d.cursor_pointer().on_click(open))
        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip.clone()).build(cx))
        .child(preview)
        .child(div().debug_selector(move || named).pt(NAME_INSET).truncate().text_ui(TypeSize::Caption).text_color(c.text).child(caption(&name, cx)))
        .children(detail.map(|detail| {
            let selector = format!("attached-detail-{at}-{detail}");
            div().debug_selector(move || selector).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)
        }))
        .into_any_element()
}

/// The preview's inside: the picture, the first lines or cells, else the kind's mark.
fn preview_of(face: &Face, cx: &App) -> AnyElement {
    let Face { at, said, picture, picture_kind, local, .. } = face;
    let (at, picture_kind) = (*at, *picture_kind);
    let said = said.as_ref();
    let c = cx.theme().colors.clone();
    let syntax = cx.theme().colors.syntax.clone();
    if let Some(picture) = picture {
        return div().debug_selector(move || format!("tile-picture-{at}")).size_full().child(kuvo_ui::picture(picture.clone(), cx).size_full().object_fit(ObjectFit::Cover)).into_any_element();
    }
    let kind = said.map(|tile| tile.kind);
    // (A box still making it, or not heard from yet, gives no picture: a picture on this computer
    // is drawn from its file.)
    if let Some(path) = local.as_ref().filter(|_| picture_kind && said.is_none_or(|tile| tile.preview.picture.is_none())) {
        return div()
            .debug_selector(move || format!("tile-picture-{at}"))
            .size_full()
            .child(kuvo_ui::picture(path.clone(), cx).size_full().object_fit(ObjectFit::Cover).with_fallback(|| Icon::new(IconName::Image).size(IconSize::Medium).into_any_element()))
            .into_any_element();
    }
    if let Some(lines) = said.and_then(|tile| tile.preview.lines.as_ref()).filter(|lines| !lines.is_empty()) {
        let code = kind == Some(TileKind::Code) && said.is_some_and(|tile| tile.preview.language.is_some());
        let markdown = kind == Some(TileKind::Markdown);
        return div()
            .debug_selector(move || format!("tile-lines-{at}"))
            .size_full()
            .px(px(5.))
            .py(px(4.))
            .flex()
            .flex_col()
            .font_family(if markdown { kuvo_ui::theme::UI_FONT } else { MONO_FONT })
            .text_size(px(6.5))
            .line_height(px(8.))
            .text_color(c.text_muted)
            .children(lines.iter().take(7).enumerate().map(|(at, line)| {
                let line = if line.is_empty() { " ".to_owned() } else { line.clone() };
                let first = line.split_whitespace().next().unwrap_or("");
                let color = if code && KEYWORDS.contains(&first) {
                    syntax.keyword
                } else if markdown && at == 0 && line.starts_with('#') {
                    c.text
                } else {
                    c.text_muted
                };
                div().whitespace_nowrap().overflow_hidden().text_color(color).when(markdown && at == 0, |d| d.font_weight(gpui::FontWeight::SEMIBOLD)).child(line)
            }))
            .into_any_element();
    }
    if let Some(cells) = said.and_then(|tile| tile.preview.cells.as_ref()).filter(|cells| !cells.is_empty()) {
        return div()
            .debug_selector(move || format!("tile-cells-{at}"))
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(6.5))
            .line_height(px(10.))
            .text_color(c.text_muted)
            .children(cells.iter().take(5).map(|row| {
                div().flex().h(px(11.)).border_b_1().border_color(c.border).children(row.iter().take(4).map(|cell| {
                    div().flex_1().min_w_0().px(px(3.)).overflow_hidden().whitespace_nowrap().border_r_1().border_color(c.border).child(cell.clone())
                }))
            }))
            .into_any_element();
    }
    // Its kind's mark, quiet: a picture still being read, a file with nothing to show.
    let icon = match kind {
        Some(TileKind::Picture) => IconName::Image,
        Some(TileKind::Archive) => IconName::Archive,
        None if picture_kind => IconName::Image,
        _ => IconName::File,
    };
    let label = said.and_then(|tile| tile.kind_label.clone()).filter(|_| !matches!(kind, Some(TileKind::Picture) | None));
    div()
        .debug_selector(move || format!("tile-mark-{at}"))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .child(Icon::new(icon).size(IconSize::Medium).color(c.text_faint))
        .children(label.map(|label| div().text_size(px(9.)).text_color(c.text_faint).child(label.to_uppercase())))
        .into_any_element()
}

/// The words a line of code starts with that are tinted as keywords.
const KEYWORDS: &[&str] = &[
    "pub", "fn", "let", "use", "impl", "struct", "enum", "const", "mod", "async", "function", "def", "class", "import", "export", "from", "return", "if", "else",
    "for", "while", "match", "type", "interface", "var", "package", "func",
];

/// Where a sent picture is on its conversation's computer, where it's a file there.
pub fn sent_path(picture: &kuvo_box::pictures::Picture) -> Option<PathBuf> {
    match &picture.source {
        kuvo_box::pictures::Source::File(uri) => kuvo_box::pictures::path_of(uri).map(PathBuf::from),
        _ => None,
    }
}

/// What a sent message carried, as the tiles the composer showed it as: in a row at its end that
/// wraps, over its bubble. A picture is its box's small one, else as the conversation has read it, and
/// opens in the viewer as its pictures do; the rest are as their box said them (`Previews::read_new`) and open as a
/// file it shows does. None with nothing carried.
pub fn sent_row(ix: usize, carried: &[Carried], looks: &Looks, cx: &App) -> Option<AnyElement> {
    if carried.is_empty() {
        return None;
    }
    let tiles = carried.iter().enumerate().map(|(n, each)| {
        // (Past the composer's own numbers, so no two tiles of a window share one.)
        let at = (ix + 1) * 1000 + n;
        let mut face = Face { at, name: each.name.clone(), picture_kind: false, local: None, said: None, picture: None, trouble: None };
        let open: Option<Open> = match &each.how {
            How::Picture(id) => {
                face.picture_kind = true;
                let (id, open, retry) = (id.clone(), looks.open.clone(), looks.again.clone());
                let path = looks.shown.iter().find(|picture| picture.id == id).and_then(sent_path);
                let there = looks.previews.zip(path.as_deref());
                let gone = there.is_some_and(|(previews, path)| previews.trouble(path) == Some(&Trouble::Missing));
                match looks.read.get(&id) {
                    // (The whole is read as it's opened.)
                    _ if let Some((said, small)) = there.and_then(|(previews, path)| previews.tile(path).zip(previews.picture(path))) => {
                        (face.said, face.picture) = (Some(said.clone()), Some(small.clone()));
                        Some(Box::new(move |_, window, cx| open(&id, window, cx)))
                    }
                    None if gone => {
                        face.trouble = Some(("Not found".into(), "This picture is no longer there.".into()));
                        None
                    }
                    Some(read @ (Read::Shown { thumb, .. } | Read::Preview { thumb, .. })) => {
                        face.picture = Some(thumb.clone());
                        let label = Path::new(&each.name).extension().map(|extension| extension.to_string_lossy().to_uppercase());
                        face.said = Some(Tile { name: each.name.clone(), size: read.file_size().unwrap_or_default(), kind: TileKind::Picture, kind_label: label, ..Tile::default() });
                        Some(Box::new(move |_, window, cx| open(&id, window, cx)))
                    }
                    // (One that couldn't be read says so; a click reads it again where that may help.)
                    Some(Read::Failed { why, again: true }) => {
                        face.trouble = Some(("Try Again".into(), why.clone().into()));
                        Some(Box::new(move |_, window, cx| retry(&id, window, cx)))
                    }
                    Some(Read::Failed { why, again: false }) => {
                        face.trouble = Some(("Can’t be shown".into(), why.clone().into()));
                        None
                    }
                    Some(Read::Missing) => {
                        face.trouble = Some(("Not found".into(), "This picture is no longer there.".into()));
                        None
                    }
                    _ => {
                        face.said = each.said.clone();
                        Some(Box::new(move |_, window, cx| open(&id, window, cx)))
                    }
                }
            }
            How::Path(path) | How::Here(path) => {
                let path = PathBuf::from(path);
                face.said = looks.previews.and_then(|previews| previews.tile(&path)).cloned().or_else(|| each.said.clone());
                face.picture = looks.previews.and_then(|previews| previews.picture(&path)).cloned();
                let trouble = looks.previews.and_then(|previews| previews.trouble(&path)).filter(|_| matches!(each.how, How::Path(_)));
                match trouble {
                    // (Gone: it says so, as a picture that's gone does, and opens nothing.)
                    Some(Trouble::Missing) => {
                        face.trouble = Some(("Not found".into(), "This file is no longer there.".into()));
                        None
                    }
                    // (Its computer didn't answer: a click tries again.)
                    Some(Trouble::Failed { why, again: true }) => {
                        face.trouble = Some(("Try Again".into(), why.clone().into()));
                        let (path, uri, open) = (path.to_string_lossy().into_owned(), each.uri.clone(), looks.file_actions.open_path.clone());
                        Some(Box::new(move |_, window, cx| open(&path, uri.as_deref(), window, cx)))
                    }
                    // (Nothing here opens it: it says so, as a picture that can't be shown does.)
                    Some(Trouble::Failed { why, again: false }) => {
                        face.trouble = Some(("Can’t be opened".into(), why.clone().into()));
                        None
                    }
                    None if matches!(each.how, How::Here(_)) => {
                        // (On this computer: shown in its folder, as the composer's tile does.)
                        Some(Box::new(move |_, _, cx| cx.reveal_path(&path)))
                    }
                    None => {
                        let (path, uri, open) = (path.to_string_lossy().into_owned(), each.uri.clone(), looks.file_actions.open_path.clone());
                        Some(Box::new(move |_, window, cx| open(&path, uri.as_deref(), window, cx)))
                    }
                }
            }
            How::Bare { size } => {
                face.said = each.said.clone().or_else(|| size.map(|size| Tile { name: each.name.clone(), size, ..Tile::default() }));
                None
            }
        };
        let key = match &each.how {
            How::Picture(id) | How::Path(id) | How::Here(id) => id.clone(),
            How::Bare { .. } => each.name.clone(),
        };
        div().debug_selector(move || format!("sent-file-{key}")).flex_none().child(tile(face, open, None, cx)).into_any_element()
    });
    Some(div().debug_selector(move || format!("sent-files-{ix}")).flex().flex_wrap().justify_end().gap(space::S2).children(tiles).into_any_element())
}

/// A shared entity for a composer's previews.
pub fn previews(cx: &mut App) -> Entity<Previews> {
    cx.new(|_| Previews::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tile's caption is cut once, in its middle, to what fits its width: never cut again at its
    /// end ("Pasted….36…"), and names alike stay apart by their ends.
    #[gpui::test]
    fn a_long_name_is_cut_once_in_its_middle_to_fit_its_tile(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert_eq!(caption("crash.log", cx), "crash.log");
            let names = ["Pasted Image 2026-12-12 at 10.25.36.png", "Pasted Image 2026-12-12 at 10.25.54.png"];
            let shown: Vec<String> = names.iter().map(|name| caption(name, cx)).collect();
            for (name, shown) in names.iter().zip(&shown) {
                assert!(kuvo_ui::path::text_width(shown, TypeSize::Caption.size(), cx) <= px(TILE), "{shown:?} fits its tile");
                assert_eq!(shown.matches('…').count(), 1, "cut once: {shown:?}");
                assert!(shown.ends_with(&name[name.len() - 6..]), "its end kept: {shown:?}");
            }
            assert_ne!(shown[0], shown[1], "told apart");
        });
    }
}
