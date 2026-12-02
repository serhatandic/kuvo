//! What goes with a message, over its field: every attachment the same tile (#5269), an 88 px tile
//! with a 60 px preview the box that has the file made (a picture, a PDF's first page, a text's
//! first lines in small mono, a sheet's first cells, else its kind's mark), its name under it and
//! its kind and size under that, × in the corner. Many keep to one row that scrolls sideways. The
//! conversation's composer and a side chat's draw theirs so; the app draws only what the box said.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Image, InteractiveElement, IntoElement, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Window, div, img, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::attachments::{Tile, TileKind};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    theme::{MONO_FONT, radius, space},
};

/// A tile's width, and its preview's height.
pub const TILE: f32 = 88.;
const PREVIEW: f32 = 60.;
/// Past this many, a count says how many there are at the row's end.
const COUNTED: usize = 6;

/// What's known of each attachment's tile, by its path: what its box said, and its preview's
/// picture once read.
#[derive(Default)]
pub struct Previews {
    said: HashMap<PathBuf, Tile>,
    pictures: HashMap<PathBuf, Arc<Image>>,
    asked: HashMap<PathBuf, String>,
}

impl Previews {
    pub fn tile(&self, path: &Path) -> Option<&Tile> {
        self.said.get(path)
    }

    /// What `path`'s box said of it; its preview's picture read from there, where it has one.
    pub fn take(&mut self, path: PathBuf, tile: Tile, client: &BoxClient, cx: &mut Context<Self>) {
        let address = tile.preview.picture.clone();
        self.said.insert(path.clone(), tile);
        cx.notify();
        let Some(address) = address else { return };
        if self.asked.get(&path) == Some(&address) {
            return;
        }
        self.asked.insert(path.clone(), address.clone());
        let client = client.clone();
        let read = cx.background_executor().spawn(async move {
            client.attachment_picture(&address).ok().and_then(|(bytes, _)| crate::pictures::small(bytes, (TILE * 3.) as u32))
        });
        cx.spawn(async move |this, cx| {
            if let Some(picture) = read.await {
                this.update(cx, |this, cx| {
                    this.pictures.insert(path, picture);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// `paths`' tiles, as `client`'s box says them (one on this computer, which has them): for a
    /// view that names nothing in its words (a side chat).
    pub fn read(&mut self, client: &BoxClient, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || !client.here() || !client.advertises(kuvo_box::attachments::PREVIEW_FEATURE) {
            return;
        }
        let asked = client.clone();
        let read = cx.background_executor().spawn(async move { paths.into_iter().filter_map(|path| asked.attachment_tile(&path, &[]).ok().map(|tile| (path, tile))).collect::<Vec<_>>() });
        let client = client.clone();
        cx.spawn(async move |this, cx| {
            let tiles = read.await;
            this.update(cx, |this, cx| {
                for (path, tile) in tiles {
                    this.take(path, tile, &client, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// A picture's preview drawn from the picture itself (a box that makes none, a test).
    pub fn take_picture(&mut self, path: PathBuf, picture: Arc<Image>, cx: &mut Context<Self>) {
        self.pictures.insert(path, picture);
        cx.notify();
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
            tile(at, path, said.as_ref(), picture, open, remove, cx)
        })
        .collect();
    let c = cx.theme().colors.clone();
    let count = (attached.len() > COUNTED).then(|| {
        div()
            .debug_selector(|| "attachments-count".into())
            .absolute()
            .top(px(PREVIEW / 2. - 11.))
            .right(px(0.))
            .h(px(22.))
            .px(space::S2)
            .flex()
            .items_center()
            .rounded(radius::PILL)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .child(format!("{} files", attached.len()))
    });
    Some(
        div()
            .debug_selector(|| "attachments".into())
            .relative()
            .w_full()
            .child(div().id("attachment-tiles").w_full().overflow_x_scroll().flex().gap(space::S2).pr(space::S1).children(tiles))
            .children(count)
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
                loader: Some(Arc::new(move || crate::pictures::read(&load_client, &kuvo_box::pictures::Source::Local(load_path.clone())))),
            }
        })
        .collect();
    crate::image_viewer::open(crate::image_viewer::OpenRequest { items, active: at, return_focus: Some(return_focus.clone()), on_change: None }, window, cx);
}

/// A name cut in its middle to fit a tile ("Pasted…46.png"); whole where it fits.
pub fn short_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 14 {
        return name.to_owned();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 7..].iter().collect();
    format!("{head}…{tail}")
}

fn tile<V: 'static>(
    at: usize,
    path: &Path,
    said: Option<&Tile>,
    picture: Option<Arc<Image>>,
    open: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>,
    remove: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let c = cx.theme().colors.clone();
    let name = said.map(|tile| tile.name.clone()).unwrap_or_else(|| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
    let detail = said.map(Tile::detail);
    let tip: SharedString = match &detail {
        Some(detail) => format!("{name}\n{detail}").into(),
        None => name.clone().into(),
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
        .child(preview_of(at, path, said, picture, cx))
        .child(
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
                .child(Icon::new(IconName::Close).size(IconSize::XSmall).color(c.text_muted)),
        );
    let selector = format!("attached-{at}");
    let named = format!("attached-name-{name}");
    div()
        .id(("attached", at))
        .debug_selector(move || selector)
        .flex_none()
        .w(px(TILE))
        .flex()
        .flex_col()
        .gap(px(3.))
        .cursor_pointer()
        .on_click(open)
        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip.clone()).build(cx))
        .child(preview)
        .child(div().debug_selector(move || named).pt(px(1.)).truncate().text_ui(TypeSize::Caption).text_color(c.text).child(short_name(&name)))
        .children(detail.map(|detail| {
            let selector = format!("attached-detail-{at}-{detail}");
            div().debug_selector(move || selector).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)
        }))
        .into_any_element()
}

/// The preview's inside: the picture, the first lines or cells, else the kind's mark.
fn preview_of<V: 'static>(at: usize, path: &Path, said: Option<&Tile>, picture: Option<Arc<Image>>, cx: &mut Context<V>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let syntax = cx.theme().colors.syntax.clone();
    if let Some(picture) = picture {
        return div().debug_selector(move || format!("tile-picture-{at}")).size_full().child(img(picture).size_full().object_fit(ObjectFit::Cover)).into_any_element();
    }
    let kind = said.map(|tile| tile.kind);
    // COMPAT: a box before `file.preview` (or one still making it) gives no picture: a picture on
    // this computer is drawn from its file, as before #5269. Goes once every box says `file.preview`.
    if super::is_picture(path) && said.is_none_or(|tile| tile.preview.picture.is_none()) {
        let path = path.to_path_buf();
        return div()
            .debug_selector(move || format!("tile-picture-{at}"))
            .size_full()
            .child(img(path).size_full().object_fit(ObjectFit::Cover).with_fallback(|| Icon::new(IconName::Image).size(IconSize::Medium).into_any_element()))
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
        None if super::is_picture(path) => IconName::Image,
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

/// A shared entity for a composer's previews.
pub fn previews(cx: &mut App) -> Entity<Previews> {
    cx.new(|_| Previews::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_in_its_middle() {
        assert_eq!(short_name("crash-1130.log"), "crash-1130.log");
        assert_eq!(short_name("Pasted Image 2026-11-30 at 15.02.46.png"), "Pasted….46.png");
    }
}
