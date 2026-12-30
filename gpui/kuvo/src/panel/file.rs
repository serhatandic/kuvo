//! A read-only file tab: previews from its owning computer, using the same drawing as the
//! conversation. Its folder's files can be shown or hidden beside it. Its text is selected and
//! copied as a conversation's is: a drag, double and triple click, ⌘A, ⌘C and a right-click's Copy.

use std::{rc::Rc, sync::Arc, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Subscription, Task, Window, ObjectFit, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_ui::code_block::CodeBlock;
use kuvo_ui::menu::{Menu, MenuEntry};
use kuvo_ui::selection::{self, Lead, SelectionState, Unit, UnitId};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, IconName, StyledType, TypeSize, theme::{radius, space}};

use super::files::{FilesView, Shown};
use super::file_preview::{self, Drawing, Kind, Preview};
use crate::pictures::Read;
use kuvo_ui::markdown::{self, Markdown, Selectable};
use super::{Load, Place};

/// The tree's width beside a file.
pub const TREE_WIDTH: gpui::Pixels = px(220.);

/// The one row a file's text is selected in.
const ROW: &str = "file";

pub struct FileView {
    client: BoxClient,
    live: bool,
    path: String,
    place: Option<Place>,
    on_screen: bool,
    preview: Option<Arc<Preview>>,
    kind: Kind,
    refresh: Option<Task<()>>,
    open_error: Option<String>,
    /// The folder's files, shared with its other file tabs.
    /// The user asked for it (opened it, or pressed Try Again) and it hasn't been read since: its
    /// computer is woken for it where it sleeps. Read again by itself, it never is.
    asked: bool,
    tree: Entity<FilesView>,
    tree_shown: bool,
    /// The editor a file opens in (Your settings › General), where it's on this Mac.
    editor: Option<crate::yours::editors::Editor>,
    focus: FocusHandle,
    /// Its text's selection, and what takes the keyboard when it's selected in.
    selection: SelectionState,
    text_focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    _yours: Subscription,
}

impl FileView {
    pub fn new(client: BoxClient, live: bool, path: String, tree: Entity<FilesView>, cx: &mut Context<Self>) -> FileView {
        // (The editor picked changed: the button names the new one.)
        let yours = cx.observe_global::<crate::yours::Store>(|this: &mut FileView, cx| {
            this.editor = crate::yours::editors::picked(cx);
            cx.notify();
        });
        let editor = if client.here() { crate::yours::editors::picked(cx) } else { None };
        let kind = Kind::of(&path);
        let selection = SelectionState::new();
        selection.set_rows([ROW]);
        FileView {
            client, live, path, place: None, on_screen: false, preview: None, kind, refresh: None, open_error: None, asked: true, tree, tree_shown: true, editor,
            focus: cx.focus_handle(), selection, text_focus: cx.focus_handle(), scroll: gpui::ScrollHandle::new(), _yours: yours,
        }
    }

    /// It wakes nothing by itself: its panel does, for what the user opens.
    pub(crate) fn only_read(mut self) -> Self {
        self.asked = false;
        self
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn selection(&self) -> &SelectionState {
        &self.selection
    }

    /// The text shown, as copying sees it: the rendered Markdown or table's paragraphs and cells, or
    /// the file's text (its source, its code, its JSON).
    pub fn units(&self, cx: &App) -> Vec<Unit> {
        let Some(preview) = self.preview.as_ref() else { return Vec::new() };
        let source = self.source(cx);
        match &preview.drawing {
            Drawing::Markdown { blocks, .. } | Drawing::Table(blocks) if !source => markdown::block_units(blocks, &[]),
            Drawing::Json(text) if !source => vec![Unit::new(&[0], text.trim_end_matches('\n'), Lead::Paragraph)],
            Drawing::Picture(_) | Drawing::Pdf(_) | Drawing::Unknown => Vec::new(),
            _ => vec![Unit::new(&[0], preview.cut.trim_end_matches('\n'), Lead::Paragraph)],
        }
    }

    /// What's selected, as it's copied.
    pub fn selected_text(&self, cx: &App) -> String {
        let Some((start, end)) = self.selection.range() else { return String::new() };
        selection::copy_text(&self.selection.order(), [(SharedString::from(ROW), self.units(cx))], &start, &end)
    }

    /// Selects from the first `from` to the end of the first `to` after it (for tests and shots).
    pub fn select_text(&mut self, from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = self.selection.select_text(&[(SharedString::from(ROW), self.units(cx))], from, to);
        window.focus(&self.text_focus, cx);
        cx.notify();
        found
    }

    fn copy(&mut self, _: &selection::Copy, _: &mut Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.selected_text(cx), cx);
    }

    fn select_all(&mut self, _: &selection::SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if !self.units(cx).is_empty() {
            self.selection.select_all(ROW, ROW);
            cx.notify();
        }
    }

    /// What a right-click on its text offers: Copy and Select All.
    fn text_menu(view: &Entity<FileView>, cx: &mut App) -> Entity<Menu> {
        let has_selection = !view.read(cx).selection.is_empty();
        let (copy_view, all_view) = (view.clone(), view.clone());
        cx.new(|cx| {
            Menu::new(cx)
                .entry(MenuEntry::new("Copy").shortcut(selection::COPY_KEYS).disabled(!has_selection).on_select(move |_, cx| {
                    let text = copy_view.read(cx).selected_text(cx);
                    selection::copy_to_clipboard(text, cx);
                }))
                .entry(MenuEntry::new("Select All").shortcut(selection::SELECT_ALL_KEYS).on_select(move |window, cx| {
                    all_view.update(cx, |this, cx| this.select_all(&selection::SelectAll, window, cx));
                }))
        })
    }

    pub fn read(&self) -> &Load<Shown> {
        self.preview.as_ref().map_or(&Load::Loading, |preview| &preview.read)
    }

    pub fn tree_shown(&self) -> bool {
        self.tree_shown
    }

    /// The editor "Open" names, where one's picked and on this Mac.
    pub fn editor(&self) -> Option<&crate::yours::editors::Editor> {
        self.editor.as_ref()
    }

    /// Its conversation's folder, and whether it's the tab on screen: as it shows (again), the file
    /// is read again, so what the agent changed since is there.
    pub fn set_place(&mut self, place: Option<Place>, on_screen: bool, cx: &mut Context<Self>) {
        let showing = on_screen && !self.on_screen;
        self.client = self.client.for_pictures(place.as_ref().and_then(|p| p.session.as_deref()));
        self.place = place;
        self.on_screen = on_screen;
        if showing {
            self.reload(cx);
        } else if !on_screen {
            self.refresh = None;
        }
    }

    /// Only the visible tab refreshes. There's no file-change stream on the file routes today:
    /// wait between reads in the active loop, and leave the last drawing alone if unchanged.
    /// Changing tabs or preview mode drops the old task (a request already sent may finish).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.on_screen { return; }
        self.refresh = None;
        let (client, path, kind) = (self.client.clone(), self.path.clone(), self.kind.clone());
        let source = self.source(cx);
        let asked = std::mem::take(&mut self.asked);
        if !self.live {
            if asked && let Err(error) = client.up() {
                self.preview = Some(Arc::new(Preview::failed(error.to_string())));
                cx.notify();
                return;
            }
            if let Some(preview) = file_preview::read(&client, &path, &kind, source, self.preview.as_deref()) {
                self.preview = Some(Arc::new(preview));
                cx.notify();
            }
            return;
        }
        let mut before = self.preview.clone();
        self.refresh = Some(cx.spawn(async move |this, cx| {
            // (One that didn't wake waits for Try Again, or for it to be back.)
            if asked && let Err(error) = client.wake().await {
                this.update(cx, |this, cx| {
                    this.preview = Some(Arc::new(Preview::failed(error.to_string())));
                    cx.notify();
                }).ok();
                return;
            }
            loop {
                let Ok(source) = this.update(cx, |this, cx| this.source(cx)) else { break };
                let (client, path, kind, old) = (client.clone(), path.clone(), kind.clone(), before.clone());
                if let Some(preview) = cx.background_executor().spawn(async move {
                    file_preview::read(&client, &path, &kind, source, old.as_deref())
                }).await {
                    before = Some(Arc::new(preview));
                    if this.update(cx, |this, cx| {
                        this.preview = before.clone();
                        cx.notify();
                    }).is_err() { break; }
                }
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
        }));
    }

    /// Try Again.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.asked = true;
        // (What it's waiting for is said meanwhile.)
        if self.client.asleep() {
            self.preview = None;
            cx.notify();
        }
        self.reload(cx);
    }

    fn source(&self, cx: &App) -> bool {
        self.kind.switch_kind().is_some_and(|key| crate::yours::now(cx).panel.source_kinds.contains(&key))
    }

    pub fn set_source(&mut self, source: bool, cx: &mut Context<Self>) {
        if let Some(key) = self.kind.switch_kind() {
            crate::yours::change(crate::yours::Change::FileSource(key, source), cx);
            self.reload(cx);
            cx.notify();
        }
    }

    pub fn toggle_tree(&mut self, cx: &mut Context<Self>) {
        self.tree_shown = !self.tree_shown;
        if self.on_screen {
            self.tree.update(cx, |tree, cx| tree.set_place(self.place.clone(), self.tree_shown, cx));
        }
        cx.notify();
    }

    /// Where the file is: its folder's name, then each folder down to it, then its name.
    fn crumbs(&self) -> Vec<String> {
        let place = self.place.as_ref().map(|place| place.directory.trim_end_matches('/').to_owned());
        match place.as_deref().and_then(|place| self.path.strip_prefix(&format!("{place}/")).map(|inside| (place, inside))) {
            Some((place, inside)) => std::iter::once(place.rsplit('/').next().unwrap_or(place).to_owned()).chain(inside.split('/').map(str::to_owned)).collect(),
            // A file outside the folder: the end of its path.
            None => {
                let parts: Vec<&str> = self.path.trim_start_matches('/').split('/').collect();
                parts[parts.len().saturating_sub(3)..].iter().map(|part| (*part).to_owned()).collect()
            }
        }
    }

    /// Opens the file in the editor picked in Your settings › General, else in its own app: only
    /// a file on this computer, which this Mac's apps can open.
    // BOX-NEEDED: another computer's file would need its contents fetched to a copy here
    // (`kuvo/file`), and an editor's remote opening; a file tab leaves the button out there.
    fn open_in(&self) -> Option<Button> {
        if !self.client.here() || !matches!(self.read(), Load::Ready(Shown::Text { .. })) {
            return None;
        }
        let (label, tooltip) = match &self.editor {
            Some(editor) => (format!("Open in {}", editor.name), None),
            None => ("Open".to_owned(), Some("In your default text editor. Pick another in Settings › General.")),
        };
        let (path, editor) = (self.path.clone(), self.editor.as_ref().map(|editor| editor.id.clone()));
        let button = Button::new("file-open-in", label).ghost().size(ButtonSize::Small).icon_after(IconName::External).on_click(move |_, _, cx| crate::yours::editors::open(std::path::Path::new(&path), editor.as_deref(), cx));
        Some(match tooltip {
            Some(tooltip) => button.tooltip(tooltip),
            None => button,
        })
    }

    fn open_image_in_viewer(&self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let client = self.client.clone();
        let uri = crate::image_viewer::file_uri(&path);
        let item = crate::image_viewer::ViewerItem {
            id: format!("file:{path}"),
            name: path.rsplit('/').next().unwrap_or(&path).to_owned(),
            caption: None,
            source_tag: "Files".into(),
            local_path: self.client.here().then(|| std::path::PathBuf::from(&path)),
            read: match self.preview.as_deref().map(|preview| &preview.drawing) {
                Some(Drawing::Picture(read)) => read.clone(),
                _ => Read::Reading,
            },
            wakes: Some(self.client.clone()),
            loader: Some(crate::pictures::viewer_loader(client, kuvo_box::pictures::Source::File(uri))),
        };
        crate::image_viewer::open(crate::image_viewer::OpenRequest { items: vec![item], active: 0, return_focus: Some(self.focus.clone()), on_change: None }, window, cx);
    }

    fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let crumbs = self.crumbs();
        let last = crumbs.len().saturating_sub(1);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S2)
            .h(px(36.))
            .pl(space::S3)
            .pr(space::S2)
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .id("file-crumbs")
                    .debug_selector(|| "file-crumbs".into())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(space::S1_5)
                    .overflow_hidden()
                    .text_ui(TypeSize::Small)
                    .children(crumbs.into_iter().enumerate().flat_map(|(at, crumb)| {
                        let sep = (at > 0).then(|| kuvo_ui::OpensMark::new().into_any_element());
                        let word = if at == last {
                            div().min_w_0().truncate().medium().text_color(c.text).child(crumb).into_any_element()
                        } else {
                            div().flex_shrink_1().min_w(px(16.)).truncate().text_color(c.text_muted).child(crumb).into_any_element()
                        };
                        sep.into_iter().chain(std::iter::once(word))
                    })),
            )
            .children(self.open_in())
            .when(self.kind.switch_kind().is_some() && self.preview.as_ref().is_some_and(|preview| matches!(preview.drawing, Drawing::Markdown { .. } | Drawing::Table(_) | Drawing::Json(_))), |bar| {
                let source = self.source(cx);
                bar.child(Button::new("file-rendered", "Rendered").ghost().size(ButtonSize::Small).selected(!source)
                    .on_click(cx.listener(|this, _, _, cx| this.set_source(false, cx))))
                    .child(Button::new("file-source", "Source").ghost().size(ButtonSize::Small).selected(source)
                    .on_click(cx.listener(|this, _, _, cx| this.set_source(true, cx))))
            })
            .child(
                Button::icon_only("file-tree-toggle", IconName::PanelRight, if self.tree_shown { "Hide Files" } else { "Show Files" })
                    .ghost()
                    .size(ButtonSize::Small)
                    .selected(self.tree_shown)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_tree(cx))),
            )
            .into_any_element()
    }

    fn finder(&self) -> Option<AnyElement> {
        self.client.here().then(|| {
            let path = std::path::PathBuf::from(&self.path);
            Button::new("file-open-unshown", if cfg!(target_os = "macos") { "Open in Finder" } else { "Show in Folder" })
                .size(ButtonSize::Small).on_click(move |_, _, cx| cx.reveal_path(&path)).into_any_element()
        })
    }

    fn pdf_open(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let shown = kuvo_box::shown_files::ShownFile {
            id: self.path.clone(),
            uri: crate::image_viewer::file_uri(&self.path),
            path: self.path.clone(),
            name: self.path.rsplit('/').next().unwrap_or(&self.path).into(),
            caption: None,
            kind: kuvo_box::shown_files::FileKind::Pdf,
            computer: None,
            session: Some(self.place.as_ref().and_then(|place| place.session.clone()).unwrap_or_else(|| "files".into())),
        };
        super::run(self, self.live, cx, move || crate::open_shown::open_shown_file(&client, &shown), |this, result, cx| {
            this.open_error = result.err().map(|error| error.to_string());
            cx.notify();
        });
    }

    fn content(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(preview) = self.preview.as_ref() else {
            return kuvo_ui::small::LoadingLabel::new("file-loading", crate::waking::words(&self.client).unwrap_or_else(|| "Reading…".into())).fill().into_any_element();
        };
        if let Load::Failed(why) = &preview.read {
            return kuvo_ui::CouldntLoad::new("file-failed", "Couldn’t Read This File").then(why.clone()).on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))).quiet().into_any_element();
        }
        let source = self.source(cx);
        let capped = if source { preview.source_capped } else { preview.rendered_capped };
        let body = match &preview.drawing {
            Drawing::Markdown { blocks, pictures, .. } if !source => {
                let pictures = pictures.clone();
                let draw = Rc::new(move |url: &str, alt: &str, cx: &App| {
                    match pictures.get(url) {
                        Some(Read::Shown { thumb, width, height, .. } | Read::Preview { thumb, width, height, .. }) => div()
                            .id("file-markdown-picture").debug_selector(|| "file-markdown-picture".into())
                            .w_full().max_w(px(*width as f32)).aspect_ratio(*width as f32 / *height as f32).max_h(px(360.))
                            .child(kuvo_ui::picture(thumb.clone(), cx).size_full().object_fit(ObjectFit::Contain)).into_any_element(),
                        read => {
                            let name = if alt.is_empty() { url } else { alt };
                            let id = SharedString::from(format!("file-markdown-picture-{url}"));
                            match read {
                                Some(Read::Failed { why, .. }) => kuvo_ui::CouldntLoad::new(id, format!("{name} — {why}")).dense().into_any_element(),
                                Some(Read::Missing) => kuvo_ui::Empty::new(id, format!("{name} — Image not found.")).dense().into_any_element(),
                                // (Its name in its place while it's read, as text without its picture.)
                                _ => div().text_color(cx.theme().colors.text_muted).child(name.to_owned()).into_any_element(),
                            }
                        }
                    }
                });
                div().id("file-markdown").debug_selector(|| "file-markdown".into()).min_w_0().p(space::S4)
                    .child(Markdown::from_blocks("file-markdown", blocks.clone()).pictures(draw).wrap_code().selectable(Selectable::new(self.selection.clone(), ROW, &[]))).into_any_element()
            }
            Drawing::Table(blocks) if !source => div().id("file-table").debug_selector(|| "file-table".into()).min_w_0().p(space::S3)
                .child(Markdown::from_blocks("file-table", blocks.clone()).selectable(Selectable::new(self.selection.clone(), ROW, &[]))).into_any_element(),
            Drawing::Json(text) if !source => div().id("file-json").debug_selector(|| "file-json".into()).min_w_0()
                .child(CodeBlock::new("file-json", text.clone()).language("json").flush().wrap(true).selectable(Some((self.selection.clone(), UnitId::new(ROW, &[0]))))).into_any_element(),
            Drawing::Picture(Read::Shown { thumb, width, height, .. } | Read::Preview { thumb, width, height, .. }) => div().id("file-picture").debug_selector(|| "file-picture".into())
                .flex().flex_col().items_center().gap(space::S3).p(space::S4)
                .child(div().w_full().max_w(px(*width as f32)).aspect_ratio(*width as f32 / *height as f32).max_h(px(520.))
                    .child(kuvo_ui::picture(thumb.clone(), cx).size_full().object_fit(ObjectFit::Contain)))
                .child(Button::new("files-open-image", "View Image").icon(IconName::ExpandEditor).size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, window, cx| this.open_image_in_viewer(window, cx)))).into_any_element(),
            // (Still being read: never said as failed before it has.)
            Drawing::Picture(Read::Reading | Read::Rereading { .. }) => kuvo_ui::small::LoadingLabel::new("file-picture-loading", "Reading…").fill().into_any_element(),
            Drawing::Picture(Read::Missing) => kuvo_ui::Empty::new("file-picture-failed", "Image Not Found").then("This file was deleted.").quiet().when_some(self.finder(), |e, finder| e.action(finder)).into_any_element(),
            Drawing::Picture(read) => {
                let (why, again) = match read {
                    Read::Failed { why, again } => (why.as_str(), *again),
                    _ => ("Couldn’t load this image.", true),
                };
                kuvo_ui::CouldntLoad::new("file-picture-failed", "Couldn’t Show This Image")
                    .then(why.to_owned())
                    .when(again, |piece| piece.on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))))
                    .when_some(self.finder(), |piece, finder| piece.action(finder))
                    .quiet()
                    .into_any_element()
            }
            Drawing::Pdf(picture) => div().flex().flex_col().items_center().gap(space::S3).p(space::S4)
                .children(picture.as_ref().map(|picture| kuvo_ui::picture(picture.clone(), cx).w_full().h(px(360.)).object_fit(ObjectFit::Contain)))
                .child(Button::new("file-pdf-open", "Open PDF").size(ButtonSize::Small).icon_after(IconName::External)
                    .on_click(cx.listener(|this, _, _, cx| this.pdf_open(cx))))
                .children(self.open_error.clone().map(|why| div().text_color(c.text_muted).child(why))).into_any_element(),
            Drawing::Unknown => div().id("file-unknown").debug_selector(|| "file-unknown".into()).flex().flex_1()
                .child(kuvo_ui::Empty::new("file-unknown-words", if capped { "Too Big to Show Here" } else { "Can’t Show This Kind of File" }).quiet().when_some(self.finder(), |e, finder| e.action(finder))).into_any_element(),
            _ => {
                let language = match &self.kind {
                    Kind::Text(language) => language.as_str(),
                    Kind::Json => "json",
                    Kind::Markdown => "markdown",
                    _ => "",
                };
                div().id("file-source-view").debug_selector(|| "file-source-view".into()).min_w_0()
                    .child(CodeBlock::new("file-code", preview.cut.clone()).language(language.to_owned()).line_numbers(true).flush().selectable(Some((self.selection.clone(), UnitId::new(ROW, &[0]))))).into_any_element()
            }
        };
        let scrolled = div().id("file-scroll").debug_selector(|| "file-viewer".into()).flex().flex_col().size_full().min_h_0().min_w_0().overflow_y_scroll().track_scroll(&self.scroll)
            .when(capped, |d| d.child(div().id("file-capped").debug_selector(|| "file-capped".into())
                .px(space::S4).py(space::S2).text_ui(TypeSize::Caption).text_color(c.text_muted)
                .child("This file is too large to show in full.")))
            .child(body);
        // Selected in as a conversation is: held past its top or bottom, it scrolls on.
        let scroll = self.scroll.clone();
        div().flex().flex_col().flex_1().min_h_0().min_w_0()
            .child(crate::composer::dock::transcript("file-text-menu", &self.selection, &self.text_focus, scrolled, move |by| {
                let (at, most) = (scroll.offset(), scroll.max_offset());
                scroll.set_offset(gpui::point(at.x, (at.y - by).clamp(-most.y, px(0.))));
            }, cx))
            .into_any_element()
    }
}

impl Focusable for FileView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FileView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let path: SharedString = self.path.clone().into();
        self.tree.update(cx, |tree, cx| tree.set_selected(Some(path.to_string()), cx));
        div()
            .track_focus(&self.focus)
            .key_context("File")
            .size_full()
            .flex()
            .flex_col()
            .child(self.bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex().flex_col().flex_1().min_w_0().child(self.content(cx)))
                    .when(self.tree_shown, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "file-tree".into())
                                .w(TREE_WIDTH)
                                .flex_none()
                                .h_full()
                                .border_l_1()
                                .border_color(c.border)
                                .rounded(radius::SMALL)
                                .child(self.tree.clone()),
                        )
                    }),
            )
    }
}

impl crate::composer::dock::Transcript for FileView {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }

    fn copy(&mut self, action: &selection::Copy, window: &mut Window, cx: &mut Context<Self>) {
        FileView::copy(self, action, window, cx)
    }

    fn select_all(&mut self, action: &selection::SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        FileView::select_all(self, action, window, cx)
    }

    fn menu(view: &Entity<Self>, _: &mut Window, cx: &mut App) -> Entity<Menu> {
        FileView::text_menu(view, cx)
    }
}
