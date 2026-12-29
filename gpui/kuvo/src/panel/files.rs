//! Files: the conversation's folder as its box lists it, one folder at a time as each opens
//! (`kuvo/folders` with `files=1`), folders first; a folder the box can't read says why, with Try
//! Again. Above it, "Filter files…" asks the box for the files whose path has what's typed
//! (`kuvo/files/find`), best first as it ranks them. A file picked opens in a tab of its own.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};
use kuvo_box::BoxClient;
use kuvo_box::find::{FILES_FIND, Found};
use kuvo_box::folders::{FileText, Folder, Unreadable};
use kuvo_ui::code_block::CodeBlock;
use kuvo_ui::text_field::TextFieldEvent;
use kuvo_ui::{ActiveTheme, ColumnRowHeight, Icon, IconName, IconSize, StyledType, TextField, TypeSize, column_row_of, selectable_column_row_of, theme::{APCA_FAINT, ensure_minimum_contrast, space}};

use super::{Load, Place, run};

/// The most lines a file shows: past it, the rest is counted.
pub const LINES_MOST: usize = 3_000;

/// What a folder's read gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    Loading,
    Listed(Folder),
    Unreadable(Unreadable),
    Failed(String),
}

/// A file opened to read.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    Text { text: String, lines: usize },
    /// Not text (a picture, a binary), or too big: said instead.
    Unshown(String),
}

/// One line of the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Folder { path: String, name: String, depth: usize, open: bool },
    File { path: String, name: String, depth: usize },
    /// An open folder's state in its files' place: reading, why it can't be read, or empty.
    Note { folder: String, depth: usize, read: Read },
}

/// A file picked in the tree, or among what the filter found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFile(pub String);

pub struct FilesView {
    client: BoxClient,
    live: bool,
    place: Option<Place>,
    shown: bool,
    /// A bot keeps its client even when its computer's connection arrives or changes.
    generation: Option<u64>,
    folders: HashMap<String, Read>,
    open: HashSet<String>,
    /// The tree's rows, worked out as folders are read, opened or closed (not on each frame).
    rows: std::rc::Rc<Vec<Row>>,
    /// The file showing in its tab, or the folder an agent showed, marked in the tree.
    selected: Option<String>,
    /// A folder an agent showed (`show_in_panel`, #5544): opened down to it once there's a place,
    /// then scrolled to (row 0 for the top) as the tree is read, until every folder it waits on
    /// has been read again (so what changed above it can't push it out of view). Until then a
    /// scroll of the user's own is brought back to it; a folder opened or closed stops that.
    revealing: Option<String>,
    scroll_to: Option<String>,
    awaiting: HashSet<String>,
    scroll: UniformListScrollHandle,
    filter: Entity<TextField>,
    /// What the box found for the filter's text, and the text it was asked.
    found: Option<(String, Load<Found>)>,
    focus: FocusHandle,
    /// Its computer is being woken, as its panel says: what can't be read there is still coming.
    waking: bool,
    _filter: Subscription,
}

impl EventEmitter<OpenFile> for FilesView {}

impl FilesView {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> FilesView {
        let filter = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Filter files…"));
        let watch = cx.subscribe(&filter, |this: &mut FilesView, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => this.find(cx),
            TextFieldEvent::Submit(_) => {
                if let Some(first) = this.found().and_then(|found| found.files.first()).map(|file| file.path.clone()) {
                    cx.emit(OpenFile(first));
                }
            }
            TextFieldEvent::Cancel => this.filter.update(cx, |field, cx| field.set_text("", cx)),
        });
        FilesView { client, live, place: None, shown: false, generation: None, folders: HashMap::new(), open: HashSet::new(), rows: Default::default(), selected: None, revealing: None, scroll_to: None, awaiting: HashSet::new(), scroll: UniformListScrollHandle::new(), filter, found: None, focus: cx.focus_handle(), waking: false, _filter: watch }
    }

    /// Whether its folder was read: there's something to show.
    pub(crate) fn has_read(&self) -> bool {
        self.place.as_ref().is_some_and(|place| matches!(self.folders.get(&place.directory), Some(Read::Listed(_))))
    }

    pub(crate) fn set_waking(&mut self, waking: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.waking, waking) != waking {
            cx.notify();
        }
    }

    pub fn filter(&self) -> &Entity<TextField> {
        &self.filter
    }

    /// What the box found for the filter's text, once it's said.
    pub fn found(&self) -> Option<&Found> {
        self.found.as_ref().and_then(|(_, found)| found.ready())
    }

    pub fn set_place(&mut self, place: Option<Place>, shown: bool, cx: &mut Context<Self>) {
        let moved = self.place.as_ref().map(|place| &place.directory) != place.as_ref().map(|place| &place.directory);
        let showing = shown && !self.shown;
        self.place = place;
        self.shown = shown;
        if moved {
            self.folders.clear();
            self.open.clear();
            self.found = None;
            self.selected = None;
            self.stop_scrolling();
            self.rebuild();
        }
        // (Held until there's a place to open it in.)
        if self.place.is_some() && let Some(folder) = self.revealing.take() {
            self.open_down_to(folder, cx);
        }
        // As it shows (again): its open folders read again, so what the agent made since is there.
        if (moved || showing) && shown {
            self.reload(cx);
        }
        cx.notify();
    }

    /// Marks the file showing in its tab.
    pub fn set_selected(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.selected != path {
            self.selected = path;
            cx.notify();
        }
    }

    /// Opens the tree at a folder an agent showed: each folder down to it opened (it too, so its
    /// files show), it selected and scrolled to. Read as the tree shows.
    pub fn reveal(&mut self, folder: &str, cx: &mut Context<Self>) {
        let folder = folder.trim_end_matches('/').to_owned();
        if self.place.is_some() {
            self.open_down_to(folder, cx);
            if self.shown {
                self.reload(cx);
            }
        } else {
            self.revealing = Some(folder);
        }
        cx.notify();
    }

    /// The folders from the top down to `folder`, opened, it selected; the top itself, scrolled to;
    /// one outside the top is left as it is.
    fn open_down_to(&mut self, folder: String, cx: &mut Context<Self>) {
        let Some(directory) = self.place.as_ref().map(|place| place.directory.clone()) else { return };
        let top = directory.trim_end_matches('/');
        let below = if folder == top { Some("") } else { folder.strip_prefix(top).and_then(|rest| rest.strip_prefix('/')) };
        let Some(below) = below else { return };
        let mut at = top.to_owned();
        for name in below.split('/').filter(|name| !name.is_empty()) {
            at = format!("{at}/{name}");
            self.open.insert(at.clone());
        }
        // (The tree, not what an earlier filter found.)
        self.filter.update(cx, |field, cx| field.set_text("", cx));
        self.found = None;
        self.selected = (at != top).then(|| at.clone());
        self.scroll_to = Some(at);
        // What's read as it shows: the top and every open folder.
        self.awaiting = std::iter::once(directory).chain(self.open.iter().cloned()).collect();
        self.rebuild();
    }

    fn stop_scrolling(&mut self) {
        self.scroll_to = None;
        self.awaiting.clear();
    }

    fn peer_generation(&self) -> Option<u64> {
        (!self.client.here()).then(|| self.client.transport().known_generation())
    }

    /// Reads the top folder, and each open one, again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.place.clone() else { return };
        self.generation = self.peer_generation();
        let mut folders: Vec<String> = self.open.iter().cloned().collect();
        folders.sort();
        for folder in std::iter::once(place.directory).chain(folders) {
            self.read(folder, false, cx);
        }
        if self.found.is_some() { self.find(cx); }
    }

    /// `opened`: the user asked for it, so its computer is woken for it where it sleeps. By itself
    /// the tree wakes nothing, and what showed stays.
    fn read(&mut self, folder: String, opened: bool, cx: &mut Context<Self>) {
        if !opened && self.client.asleep() && matches!(self.folders.get(&folder), Some(Read::Listed(_))) {
            self.awaiting.remove(&folder);
            return;
        }
        // What showed stays while it's read again.
        self.folders.entry(folder.clone()).or_insert(Read::Loading);
        self.rebuild();
        let client = self.client.clone();
        let generation = self.generation;
        let asked = folder.clone();
        run(self, self.live, cx, move || {
            if opened {
                client.up().map_err(Err)?;
            }
            client.folder(&asked)
        }, move |this, read, cx| {
            // (Its connection changed since: all of it is read again as it draws.)
            if this.generation != generation {
                cx.notify();
                return;
            }
            let read = match read {
                Ok(listed) => Read::Listed(listed),
                Err(Ok(unreadable)) => Read::Unreadable(unreadable),
                Err(Err(error)) => Read::Failed(error.to_string()),
            };
            this.awaiting.remove(&folder);
            this.folders.insert(folder, read);
            this.rebuild();
            cx.notify();
        });
    }

    /// Asks the box for the files whose path has the filter's text.
    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).text().trim().to_owned();
        let Some(place) = self.place.clone().filter(|_| !query.is_empty()) else {
            self.found = None;
            cx.notify();
            return;
        };
        self.found = Some((query.clone(), Load::Loading));
        let client = self.client.clone();
        let generation = self.generation;
        let asked = query.clone();
        run(self, self.live, cx, move || client.find_files(&place.directory, &asked), move |this, found, cx| {
            // (Only the answer to what's typed now.)
            if this.generation != generation || this.found.as_ref().map(|(at, _)| at) != Some(&query) {
                return;
            }
            this.found = Some((query, match found {
                Ok(found) => Load::Ready(found),
                Err(error) => Load::Failed(error.to_string()),
            }));
            cx.notify();
        });
        cx.notify();
    }

    /// Opens or closes a folder; opened the first time, it's read.
    pub fn toggle(&mut self, folder: &str, cx: &mut Context<Self>) {
        // (The user's own move: what an agent showed isn't scrolled back to.)
        self.stop_scrolling();
        if !self.open.remove(folder) {
            self.open.insert(folder.to_owned());
            if !matches!(self.folders.get(folder), Some(Read::Listed(_))) {
                self.read(folder.to_owned(), true, cx);
            }
        }
        self.rebuild();
        cx.notify();
    }

    /// Reads every folder that couldn't be read again (its computer is back: woken, #5065).
    pub fn retry_unread(&mut self, cx: &mut Context<Self>) {
        if !self.shown { return; }
        let unread: Vec<String> = self.folders.iter().filter(|(_, read)| matches!(read, Read::Failed(_) | Read::Unreadable(_))).map(|(folder, _)| folder.clone()).collect();
        for folder in unread {
            self.folders.insert(folder.clone(), Read::Loading);
            self.read(folder, false, cx);
        }
        if matches!(self.found, Some((_, Load::Failed(_)))) {
            self.find(cx);
        }
        cx.notify();
    }

    /// Try Again: reads a folder that couldn't be read again.
    pub fn retry(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.folders.insert(folder.to_owned(), Read::Loading);
        self.read(folder.to_owned(), true, cx);
        cx.notify();
    }

    /// The tree as rows: each open folder's folders, then its files, under it.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        if let Some(place) = &self.place {
            self.walk(&place.directory, 0, &mut rows);
        }
        self.rows = std::rc::Rc::new(rows);
        // (The folder an agent showed, in view as it's listed, until what's above it is read again.)
        if let Some(folder) = &self.scroll_to {
            let top = self.place.as_ref().is_some_and(|place| place.directory.trim_end_matches('/') == folder);
            let at = if top { Some(0) } else { self.rows.iter().position(|row| matches!(row, Row::Folder { path, .. } if path == folder)) };
            if let Some(at) = at {
                self.scroll.scroll_to_item(at, ScrollStrategy::Top);
            }
            if self.awaiting.is_empty() {
                self.scroll_to = None;
            }
        }
    }

    /// What's marked in the tree: the file showing, or the folder an agent showed.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn walk(&self, folder: &str, depth: usize, rows: &mut Vec<Row>) {
        match self.folders.get(folder) {
            Some(Read::Listed(listed)) => {
                if listed.folders.is_empty() && listed.files.is_empty() {
                    rows.push(Row::Note { folder: folder.to_owned(), depth, read: Read::Listed(listed.clone()) });
                }
                for named in &listed.folders {
                    let path = named.path.clone();
                    let open = self.open.contains(&path);
                    rows.push(Row::Folder { path: path.clone(), name: named.name.clone(), depth, open });
                    if open {
                        self.walk(&path, depth + 1, rows);
                    }
                }
                for file in &listed.files {
                    rows.push(Row::File { path: file.path.clone(), name: file.name.clone(), depth });
                }
            }
            Some(read) => rows.push(Row::Note { folder: folder.to_owned(), depth, read: read.clone() }),
            None => rows.push(Row::Note { folder: folder.to_owned(), depth, read: Read::Loading }),
        }
    }

    fn line(id: String) -> gpui::Stateful<gpui::Div> {
        let selector = id.clone();
        column_row_of(ColumnRowHeight::Dense)
            .w_full()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
    }

    fn row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selected_bg = cx.theme().colors.selected;
        let indent = |depth: usize| space::S2 + px(14. * depth as f32);
        match row {
            Row::Folder { path, name, depth, open } => {
                let toggled = path.clone();
                let selected = self.selected.as_ref() == Some(path);
                let selector = format!("tree-{path}");
                selectable_column_row_of(SharedString::from(selector.clone()), ColumnRowHeight::Dense, selected, cx)
                    .debug_selector(move || selector)
                    .w_full()
                    .pl(indent(*depth))
                    .pr(space::S2)
                    .when(selected, |d| d.medium())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&toggled, cx)))
                    .child(kuvo_ui::Disclosure::new(*open))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .into_any_element()
            }
            Row::File { path, name, depth } => {
                let opened = path.clone();
                let selected = self.selected.as_ref() == Some(path);
                let icon_color = if selected {
                    ensure_minimum_contrast(c.text_faint, c.surface.blend(selected_bg), APCA_FAINT)
                } else {
                    c.text_faint
                };
                let icon = if crate::image_viewer::is_image_path(name) { IconName::Image } else { IconName::File };
                let selector = format!("tree-{path}");
                selectable_column_row_of(SharedString::from(selector.clone()), ColumnRowHeight::Dense, selected, cx)
                    .debug_selector(move || selector)
                    .w_full()
                    .pl(indent(*depth) + px(18.))
                    .pr(space::S2)
                    .when(selected, |d| d.medium())
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenFile(opened.clone()))))
                    .child(Icon::new(icon).size(IconSize::XSmall).color(icon_color))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .into_any_element()
            }
            Row::Note { folder, depth, read } => {
                // (In the files' place, at the tree's own row height and indent.)
                let place = |piece: AnyElement| column_row_of(ColumnRowHeight::Dense).w_full().pl(indent(*depth) + px(18.)).pr(space::S1).child(piece).into_any_element();
                match read {
                    // (That it wakes is said once, over the tree.)
                    Read::Failed(_) if self.waking => Self::line(format!("note-{folder}")).pl(indent(*depth) + px(18.)).child(kuvo_ui::small::LoadingLabel::new(SharedString::from(format!("tree-loading-{folder}")), "Reading…").compact()).into_any_element(),
                    Read::Loading => Self::line(format!("note-{folder}")).pl(indent(*depth) + px(18.)).child(kuvo_ui::small::LoadingLabel::new(SharedString::from(format!("tree-loading-{folder}")), crate::waking::words(&self.client).unwrap_or_else(|| "Reading…".into())).compact()).into_any_element(),
                    Read::Listed(_) => place(kuvo_ui::Empty::new(SharedString::from(format!("note-{folder}")), "Empty").in_row().into_any_element()),
                    Read::Unreadable(Unreadable { reason, message }) => place(self.unreadable(folder, reason.clone().unwrap_or_else(|| message.clone()), cx)),
                    Read::Failed(why) => place(self.unreadable(folder, why.clone(), cx)),
                }
            }
        }
    }

    /// An open folder the box couldn't read, in its files' place: why, as the computer says it, and
    /// Try Again, so it never looks empty (one line, as every row of the tree is; the whole reason
    /// on hover).
    fn unreadable(&self, folder: &str, why: String, cx: &mut Context<Self>) -> AnyElement {
        let again = folder.to_owned();
        let said: SharedString = format!("Couldn’t read this folder: {why}").into();
        div()
            .id(SharedString::from(format!("unreadable-tip-{folder}")))
            .size_full()
            .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(said.clone()).build(cx))
            .child(
                kuvo_ui::CouldntLoad::new(SharedString::from(format!("unreadable-{folder}")), format!("Couldn’t read it: {why}"))
                    .icon(IconName::Warning)
                    .on_retry(cx.listener(move |this, _, _, cx| this.retry(&again, cx)))
                    .in_row(),
            )
            .into_any_element()
    }

    /// "Filter files…", where the box finds files.
    fn filter_box(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.client.gate().has(FILES_FIND) {
            return None;
        }
        Some(div().flex_none().mx(space::S2).mt(space::S2).mb(space::S1).child(kuvo_ui::SearchField::new("files-filter", &self.filter).filled().dense()).into_any_element())
    }

    /// What the box found for the filter: each file with the folder it's in, best first.
    fn found_list(&self, query: &str, found: &Load<Found>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selected_bg = cx.theme().colors.selected;
        let finding = || div().p(space::S3).child(kuvo_ui::small::LoadingLabel::new("files-finding", "Finding…").compact()).into_any_element();
        match found {
            Load::Loading => finding(),
            Load::Failed(_) if self.waking => finding(),
            Load::Failed(why) => div().p(space::S1).child(kuvo_ui::CouldntLoad::new("files-find-failed", format!("Couldn’t search: {why}")).on_retry(cx.listener(|this, _, _, cx| this.find(cx))).dense()).into_any_element(),
            Load::Ready(found) if found.files.is_empty() => div().p(space::S1).child(kuvo_ui::Empty::new("files-found-none", format!("No files match “{query}”.")).dense()).into_any_element(),
            Load::Ready(found) => div()
                .id("files-found")
                .debug_selector(|| "files-found".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(space::S2)
                .pb(space::S2)
                .children(found.files.iter().map(|file| {
                    let opened = file.path.clone();
                    let selected = self.selected.as_ref() == Some(&file.path);
                    let faint_color = if selected {
                        ensure_minimum_contrast(c.text_faint, c.surface.blend(selected_bg), APCA_FAINT)
                    } else {
                        c.text_faint
                    };
                    let hover_faint = ensure_minimum_contrast(c.text_faint, c.surface.blend(c.hover), APCA_FAINT);
                    let row_group: SharedString = format!("found-row-{}", file.path).into();
                    let selector = format!("found-{}", file.path);
                    selectable_column_row_of(SharedString::from(selector.clone()), ColumnRowHeight::Dense, selected, cx)
                        .group(row_group.clone())
                        .debug_selector(move || selector)
                        .w_full()
                        .pl(space::S2)
                        .pr(space::S2)
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenFile(opened.clone()))))
                        .child(Icon::new(IconName::File).size(IconSize::XSmall).color(faint_color))
                        .child(div().flex_none().max_w(px(160.)).truncate().child(file.name.clone()))
                        .child(div().flex_1().min_w_0().child(
                            kuvo_ui::PathLine::new(file.folder.clone())
                                .color(faint_color)
                                .when(!selected && hover_faint != faint_color, |line| line.group_hover(row_group, hover_faint)),
                        ))
                }))
                .into_any_element(),
        }
    }
}

/// The read-only text viewer, also used for recorded conversation outputs.
pub(crate) fn text_preview(name: &str, text: &str, lines: usize, cx: &App) -> AnyElement {
    let faint = cx.theme().colors.text_faint;
    let cut = text.split_inclusive('\n').take(LINES_MOST).collect::<String>();
    let language = name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap(space::S2)
        .child(CodeBlock::new("file-code", cut).language(language).line_numbers(true))
        .when(lines > LINES_MOST, |d| d.child(div().text_ui(TypeSize::Caption).text_color(faint).child(format!("The first {LINES_MOST} of {lines} lines."))))
        .into_any_element()
}

/// A file as shown: its text where the box says it's text, else that it isn't.
pub fn shown(file: FileText) -> Shown {
    if !file.text {
        return Shown::Unshown("Not a text file: nothing to show here.".into());
    }
    let lines = file.content.lines().count();
    Shown::Text { text: file.content, lines }
}

impl Focusable for FilesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FilesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // This is a local check. Only a new connection needs a fresh listing.
        if self.shown && self.generation != self.peer_generation() {
            self.reload(cx);
        }
        let top = self.place.as_ref().map(|place| place.directory.clone()).unwrap_or_default();
        let content = match (self.found.clone(), self.folders.get(&top)) {
            (Some((query, found)), _) => self.found_list(&query, &found, cx),
            // The top folder unreadable: the whole room says so.
            (None, Some(Read::Unreadable(Unreadable { message, reason }))) => kuvo_ui::CouldntLoad::new("files-failed", "Couldn’t Read This Folder")
                .then(reason.clone().unwrap_or_else(|| message.clone()))
                .on_retry(cx.listener(move |this, _, _, cx| this.retry(&top, cx)))
                .quiet()
                .into_any_element(),
            (None, _) => uniform_list("files-tree", self.rows.len(), cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let rows = this.rows.clone();
                range.filter_map(|ix| rows.get(ix)).map(|row| this.row(row, cx)).collect::<Vec<_>>()
            }))
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .px(space::S2)
            .pb(space::S2)
            .into_any_element(),
        };
        div()
            .key_context("Files")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .children(self.filter_box(cx))
            .child(div().flex().flex_col().flex_1().min_h_0().child(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_shows_and_what_the_box_says_isnt_text_says_so() {
        assert_eq!(shown(FileText { text: true, content: "one\ntwo\n".into() }), Shown::Text { text: "one\ntwo\n".into(), lines: 2 });
        assert!(matches!(shown(FileText { text: false, content: String::new() }), Shown::Unshown(_)));
    }
}
