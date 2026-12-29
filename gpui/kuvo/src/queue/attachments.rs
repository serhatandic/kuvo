//! Attachment anchors in a description, and the same file cards in the editor and on the page.

use std::{collections::{HashMap, HashSet}, ops::Range, path::PathBuf, rc::Rc};

use gpui::{AnyElement, App, Context, StatefulInteractiveElement, StyledImage as _, ObjectFit, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div, px, prelude::FluentBuilder as _};
use kuvo_box::{pictures::{Picture, Source}, work_queue::Whole};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, ButtonStyle, IconName, StyledType, TypeSize, ViewerPill, markdown, theme::{radius, space}};

use super::QueueView;
use crate::pictures::{self, Looks, Read};

const DRAFT: &str = "kuvo-attachment:draft/";
const KEPT: &str = "kuvo-attachment:file/";
// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
const LEGACY: &str = "kuvo-attachment:legacy/";

pub(crate) fn draft_marker(key: usize, name: &str) -> String {
    format!("![Attachment]({DRAFT}{key}/{})", kuvo_box::paths::segment(name))
}

fn draft_key(url: &str) -> Option<usize> {
    url.strip_prefix(DRAFT)?.split_once('/')?.0.parse().ok()
}

pub(crate) fn draft_ranges(text: &str, key: usize) -> Vec<Range<usize>> {
    markdown::image_ranges(text).into_iter().filter_map(|(range, url)| (draft_key(&url) == Some(key)).then_some(range)).collect()
}

/// Replaces the draft's stable keys with indexes into the files going with this save.
pub(super) fn for_save(body: &str, files: Vec<(usize, PathBuf)>) -> (String, Vec<PathBuf>) {
    let positions: HashMap<_, _> = files.iter().enumerate().map(|(index, (key, _))| (*key, index)).collect();
    let mut used = HashSet::new();
    let mut changes = Vec::new();
    for (range, url) in markdown::image_ranges(body) {
        if let Some(key) = draft_key(&url).filter(|key| positions.contains_key(key)) {
            used.insert(key);
            changes.push((range, key, url));
        }
    }
    // A marker deleted with the keyboard removes its file from what the draft will upload.
    let mut positions = HashMap::new();
    let mut paths = Vec::new();
    for (key, path) in files {
        if used.contains(&key) {
            positions.insert(key, paths.len());
            paths.push(path);
        }
    }
    let mut text = body.to_owned();
    for (range, key, url) in changes.into_iter().rev() {
        if let Some((_, name)) = url.strip_prefix(DRAFT).and_then(|url| url.split_once('/')) {
            text.replace_range(range, &format!("![Attachment]({DRAFT}{}/{name})", positions[&key]));
        }
    }
    (text, paths)
}

#[derive(Clone)]
pub(super) enum Origin {
    Draft(usize, PathBuf),
    Kept(String, f64),
}

#[derive(Clone)]
pub(super) struct Attachment {
    pub name: String,
    pub image: bool,
    /// Its size as the box words it.
    pub size: Option<String>,
    pub origin: Origin,
    pub anchor: Option<String>,
}

impl Attachment {
    pub(super) fn key(&self) -> String {
        match &self.origin {
            Origin::Draft(key, path) => format!("draft/{key}/{}", path.display()),
            Origin::Kept(item, at) => format!("{item}/{at}/{}", self.name),
        }
    }

    fn picture(&self) -> Picture {
        let source = match &self.origin {
            Origin::Draft(_, path) => Source::Local(path.clone()),
            Origin::Kept(_, _) => Source::File(String::new()),
        };
        Picture { id: self.key(), source, name: Some(self.name.clone()), caption: Some(self.name.clone()) }
    }
}

pub(super) fn kept(whole: &Whole) -> Vec<Attachment> {
    whole.files.iter().map(|file| Attachment {
        name: file.name.clone(),
        image: file.kind.starts_with("image/"),
        size: file.size_words.clone(),
        origin: Origin::Kept(whole.item.id.clone(), file.at),
        anchor: file.anchor.clone(),
    }).collect()
}

pub(super) fn drafts(composer: &crate::composer::Composer) -> Vec<Attachment> {
    composer.item_attachments().map(|(key, path)| Attachment {
        name: path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Attachment".into()),
        image: kuvo_box::parts::mime_of(path).starts_with("image/"),
        size: None,
        origin: Origin::Draft(key, path.clone()),
        anchor: None,
    }).collect()
}

pub(super) fn resolve<'a>(url: &str, files: &'a [Attachment]) -> Option<&'a Attachment> {
    if let Some(anchor) = url.strip_prefix(KEPT) {
        return files.iter().find(|file| file.anchor.as_deref() == Some(anchor));
    }
    if let Some(number) = url.strip_prefix(LEGACY).and_then(|number| number.parse::<usize>().ok()) {
        return files.iter().filter(|file| file.image && matches!(file.origin, Origin::Kept(..))).nth(number.checked_sub(1)?);
    }
    let key = draft_key(url)?;
    if let Some(draft) = files.iter().find(|file| matches!(file.origin, Origin::Draft(at, _) if at == key)) {
        return Some(draft);
    }
    // A computer with an older attachment implementation kept the original draft link. Match a
    // unique original name where possible. Its Files list still exposes every saved attachment.
    let (_, name) = url.strip_prefix(DRAFT)?.split_once('/')?;
    let mut named = files.iter().filter(|file| kuvo_box::paths::segment(&file.name) == name);
    let file = named.next()?;
    named.next().is_none().then_some(file)
}

pub(super) fn anchors(text: &str, files: &[Attachment]) -> Vec<(Range<usize>, String)> {
    let mut anchors: Vec<_> = markdown::image_ranges(text).into_iter().filter(|(_, url)| url.starts_with("kuvo-attachment:")).collect();
    if !text.contains("[Image ") { return anchors; }
    let protected = markdown::protected_ranges(text);
    for (start, _) in text.match_indices("[Image ") {
        let number_start = start + "[Image ".len();
        let Some((number, _)) = text[number_start..].split_once(']') else { continue };
        if number.len() > 3 || number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) { continue; }
        let end = number_start + number.len() + 1;
        if text[..start].ends_with('\\') || protected.iter().any(|range| range.start < end && start < range.end) { continue; }
        let url = format!("{LEGACY}{number}");
        if resolve(&url, files).is_some() { anchors.push((start..end, url)); }
    }
    anchors.sort_by_key(|(range, _)| range.start);
    anchors
}

// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
pub(super) fn legacy_markdown(url: &str) -> String {
    format!("![Attachment]({url})")
}

// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
pub(super) fn is_legacy(url: &str) -> bool { url.starts_with(LEGACY) }

#[derive(Clone)]
pub(super) struct Cards {
    read: HashMap<String, Read>,
    queue: gpui::WeakEntity<QueueView>,
}

impl Cards {
    pub fn image_height(&self, file: &Attachment, width: f32, cap: f32) -> f32 {
        match self.read.get(&file.key()) {
            Some(Read::Shown { width: w, height: h, .. }) => (width * *h as f32 / (*w).max(1) as f32).clamp(32., cap),
            _ => cap.min(144.),
        }
    }

    pub fn draw(&self, file: &Attachment, width: f32, cap: f32, remove: Option<(String, bool)>, cx: &App) -> AnyElement {
        let key = file.key();
        let picture = file.picture();
        let queue = self.queue.clone();
        if let Some(Read::Shown { image, thumb, .. }) = self.read.get(&key).filter(|_| file.image) {
            let group = SharedString::from(format!("queue-image-{key}"));
            let open = queue.clone();
            let expand = queue.clone();
            let expanded_picture = picture.clone();
            let copied = image.clone();
            let selector = format!("picture-{key}");
            let removal_file = file.clone();
            // (Over the picture, under the pointer: its actions in the viewer's own pill.)
            let tools = div().absolute().top(px(8.)).right(px(8.))
                .invisible().group_hover(group.clone(), |style| style.visible())
                .child(ViewerPill::bar("queue-image-tools")
                    .child(image_action("copy-queue-image", IconName::Copy, "Copy image", move |_, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::from((*copied).clone()));
                    }))
                    .child(image_action("expand-queue-image", IconName::ExpandEditor, "Open image", move |window, cx| {
                        expand.update(cx, |page, cx| page.open_picture(expanded_picture.clone(), window, cx)).ok();
                    }))
                    .when_some(remove, |tools, (url, editor)| tools.child(image_action("remove-queue-image", IconName::Trash, "Remove from description", move |_, cx| {
                        queue.update(cx, |page, cx| page.remove_picture_anchor(&removal_file, &url, editor, cx)).ok();
                    }))));
            return div().id(SharedString::from(selector.clone())).debug_selector(move || selector)
                .group(group).relative().w_full().h(px(self.image_height(file, width, cap))).rounded(px(8.))
                .overflow_hidden().cursor_pointer().bg(cx.theme().colors.sunken)
                .on_click(move |_, window, cx| {
                    open.update(cx, |page, cx| page.open_picture(picture.clone(), window, cx)).ok();
                })
                .child(kuvo_ui::picture(thumb.clone(), cx).size_full().rounded(px(8.)).object_fit(ObjectFit::Contain))
                .child(tools).into_any_element();
        }
        if file.image {
            let mut picture = picture;
            picture.caption = None;
            let load = file.clone();
            let retry = self.queue.clone();
            let looks = Looks {
                read: &self.read, reads: true, shown: &[],
                open: Rc::new(|_, _, _| {}),
                again: Rc::new(move |_, _, cx| { retry.update(cx, |page, cx| page.load_attachment(&load, true, cx)).ok(); }),
                files: &[],
                file_actions: crate::shown_files::Actions::none(),
                items: None,
                previews: None,
                kept: &[],
                reach: None,
                list: None,
            };
            let failed = matches!(self.read.get(&key), Some(Read::Failed { .. }));
            let file = file.clone();
            return div().child(pictures::picture(&picture, width, cap, &looks, cx))
                .when(failed, |d| d.child(Button::new("save-image-file", "Save image").ghost().size(ButtonSize::Small)
                    .on_click(move |_, _, cx| { queue.update(cx, |page, cx| page.save_attachment(file.clone(), cx)).ok(); })))
                .into_any_element();
        }
        let name = file.name.clone();
        let file = file.clone();
        let size = file.size.clone();
        let pending = if let Origin::Draft(key, _) = file.origin { Some(key) } else { None };
        let remove_queue = queue.clone();
        div().id(SharedString::from(format!("file-chip-{key}"))).flex().items_center().gap(space::S1)
            .when_some(size, |d, size| d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(size.clone()).build(cx)))
            .child(Button::new(SharedString::from(format!("save-{key}")), name).icon(IconName::Paperclip)
                .pill().size(ButtonSize::Small).on_click(move |_, _, cx| {
                    queue.update(cx, |page, cx| page.save_attachment(file.clone(), cx)).ok();
                }))
            .when_some(pending, |row, at| row.child(Button::icon_only(("remove-attachment", at), IconName::Close, "Remove attachment")
                .ghost().size(ButtonSize::Small).on_click(move |_, _, cx| {
                    remove_queue.update(cx, |queue, cx| queue.description().1.update(cx, |composer, cx| composer.detach(at, cx))).ok();
                })))
            .into_any_element()
    }
}

/// One of a picture's actions, in the picture viewer's chrome over the picture. A press leaves
/// the keyboard in the description being written, so a paste or Cmd-Return still reaches it.
fn image_action(id: &'static str, icon: IconName, label: &'static str, action: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement {
    Button::icon_only(id, icon, label).style(ButtonStyle::OverlayGhost).pill().size(ButtonSize::Small).keeps_focus()
        .on_click(move |_, window, cx| { cx.stop_propagation(); action(window, cx); })
}

impl QueueView {
    fn remove_picture_anchor(&mut self, file: &Attachment, url: &str, editor: bool, cx: &mut Context<Self>) {
        if editor {
            if self.saving { return; }
            if let Origin::Draft(key, _) = file.origin {
                self.description().1.update(cx, |composer, cx| composer.detach(key, cx));
                return;
            }
        }
        if editor {
            let files = self.whole().map(kept).unwrap_or_default();
            let body = self.description().0;
            let Some((range, _)) = anchors(body.read(cx).text(), &files).into_iter().find(|(_, anchor)| anchor == url) else { return };
            body.update(cx, |field, cx| {
                field.select_range(range, cx);
                field.replace_selection("", cx);
            });
        } else if let Origin::Kept(item, _) = &file.origin
            && self.whole().is_some_and(|whole| whole.item.can.edit && !whole.told)
        {
            let change = kuvo_box::work_queue::ItemChange {
                remove_inline_images: vec![(url.to_owned(), file.name.clone())],
                ..Default::default()
            };
            self.act(super::Act::Set { item: item.clone(), change: Box::new(change) }, cx);
        }
    }

    pub(super) fn attachment_cards(&self, cx: &Context<Self>) -> Cards {
        Cards { read: self.picture_reads.clone(), queue: cx.entity().downgrade() }
    }

    pub(super) fn load_attachment(&mut self, file: &Attachment, retry: bool, cx: &mut Context<Self>) {
        let key = file.key();
        if !file.image || (!retry && self.picture_reads.contains_key(&key)) { return; }
        let origin = file.origin.clone();
        let name = file.name.clone();
        self.picture_reads.insert(key.clone(), Read::Reading);
        let request = format!("queue-picture-{key}");
        self.run(request, move |client| match origin {
            Origin::Draft(_, path) => pictures::read(client, &Source::Local(path)),
            Origin::Kept(item, _) => match client.work_item_file(&item, &name) {
                Ok(bytes) => pictures::shown(bytes),
                Err(_) => Read::Failed { why: "Couldn’t load the image. Check the computer’s connection and try again.".into(), again: true },
            },
        }, move |this, result, _| {
            // A sheet may have been dismissed while its picture was decoding.
            if let Some(slot) = this.picture_reads.get_mut(&key) { *slot = result; }
            if this.live { this.list.remeasure(); }
        }, cx);
    }

    pub(super) fn open_picture(&mut self, picture: Picture, window: &mut Window, cx: &mut Context<Self>) {
        let mut attachments: Vec<Attachment> = Vec::new();
        if let Some(whole) = self.whole() {
            attachments.extend(kept(whole).into_iter().filter(|file| file.image));
        }
        attachments.extend(drafts(self.description().1.read(cx)).into_iter().filter(|file| file.image));

        let mut items: Vec<crate::image_viewer::ViewerItem> = attachments
            .into_iter()
            .map(|file| {
                let key = file.key();
                let read = self.picture_reads.get(&key).cloned().unwrap_or(Read::Reading);
                let local_path = match &file.origin {
                    Origin::Draft(_, path) => Some(path.clone()),
                    Origin::Kept(_, _) => None,
                };
                let client = self.client.clone();
                let origin = file.origin.clone();
                let name = file.name.clone();
                let loader: std::sync::Arc<dyn Fn() -> Read + Send + Sync> = std::sync::Arc::new(move || match &origin {
                    Origin::Draft(_, path) => pictures::read(&client, &Source::Local(path.clone())),
                    Origin::Kept(item, _) => match client.work_item_file(item, &name) {
                        Ok(bytes) => pictures::shown(bytes),
                        Err(_) => Read::Failed {
                            why: "Couldn’t load the image. Check the computer’s connection and try again.".into(),
                            again: true,
                        },
                    },
                });
                crate::image_viewer::ViewerItem {
                    id: key,
                    name: file.name,
                    caption: None,
                    source_tag: "Work Queue".into(),
                    local_path,
                    read,
                    wakes: None,
                    loader: Some(loader),
                }
            })
            .collect();

        let active = match items.iter().position(|item| item.id == picture.id) {
            Some(index) => index,
            None => {
                let read = self.picture_reads.get(&picture.id).cloned().unwrap_or(Read::Reading);
                let local_path = match &picture.source {
                    Source::Local(path) => Some(path.clone()),
                    _ => None,
                };
                items.push(crate::image_viewer::ViewerItem {
                    id: picture.id.clone(),
                    name: picture.name.clone().unwrap_or_else(|| "Image".into()),
                    caption: None,
                    source_tag: "Work Queue".into(),
                    local_path,
                    read,
                    wakes: None,
                    loader: None,
                });
                items.len() - 1
            }
        };

        crate::image_viewer::open(
            crate::image_viewer::OpenRequest {
                items,
                active,
                return_focus: window.focused(cx),
                on_change: None,
            },
            window,
            cx,
        );
    }

    fn save_attachment(&mut self, file: Attachment, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_new_path(&std::env::temp_dir(), Some(&file.name));
        let opened = self.sheet_opened;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let saved = cx.background_executor().spawn(async move {
                let bytes = match file.origin {
                    Origin::Draft(_, path) => std::fs::read(path).map_err(|_| ()),
                    Origin::Kept(item, _) => client.work_item_file(&item, &file.name).map_err(|_| ()),
                }?;
                std::fs::write(path, bytes).map_err(|_| ())
            }).await;
            if saved.is_err() {
                this.update(cx, |this, cx| {
                    let error = "Couldn’t save the attachment. Check the file and choose a writable folder, then try again.".into();
                    if this.sheet.is_some() && this.sheet_opened == opened { this.sheet_error = Some(error); } else { this.problem = Some(error); }
                    cx.notify();
                }).ok();
            }
        }).detach();
    }
}

pub(super) fn unavailable(cx: &App) -> AnyElement {
    div().p(space::S2).rounded(radius::NAV).bg(cx.theme().colors.sunken)
        .text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted)
        .child("Attachment unavailable").into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_editor_attachment_anchors_follow_files_after_a_draft_removal() {
        let first = draft_marker(5, "Review [wide].png");
        let other = draft_marker(7, "Notes.pdf");
        let body = format!("Start\n{other}\n{first}\nEnd");
        let first_file = PathBuf::from("Review [wide].png");
        let other_file = PathBuf::from("Notes.pdf");
        let (saved, paths) = for_save(&body, vec![(4, "Removed.jpg".into()), (5, first_file.clone()), (7, other_file.clone())]);
        assert_eq!(paths, [first_file, other_file]);
        assert_eq!(saved, format!("Start\n{}\n{}\nEnd", draft_marker(1, "Notes.pdf"), draft_marker(0, "Review [wide].png")));
    }
}
