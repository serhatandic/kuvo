//! A text field: one line, or many lines growing with their text like a composer.
//!
//! It does what a Mac text field does: typing, selection with the mouse and keyboard (by
//! character, word, line and all), copy, cut, paste, undo and redo, and input methods (marked
//! text for Japanese and Chinese, the character palette). Multi-line fields grow from a
//! minimum to a maximum number of lines, then scroll. Return submits (or adds a line, if the
//! field is told to), Shift-Return always adds a line.
//!
//! Adapted in part from GPUI's `examples/input.rs` (Copyright 2022 - 2025 Zed Industries, Inc.,
//! Apache-2.0; the license text is in `Licenses/gpui.txt` at the repository's root), and
//! modified: the selection model, grapheme movement, clipboard actions, UTF-16 helpers and
//! the input-handler methods follow that example; words, lines, many lines, undo, the mouse
//! beyond single clicks, events and the look are ours.

mod layout;
mod markdown;
mod places;
mod secret_clipboard;

use std::path::PathBuf;
use std::{ops::Range, time::Duration};

use gpui::{
    AnyElement, App, Bounds, ClipboardEntry, ClipboardItem, Context, Image, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Point, Render, ScrollEvent, SharedString, Styled, UTF16Selection,
    Window, actions, div, point, px, prelude::FluentBuilder as _,
};
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroize;

/// How often a drag held past a field's edge scrolls it on: a frame at 60 a second.
const EDGE_TICK: Duration = Duration::from_millis(16);

use crate::theme::{ActiveTheme, StyledType, space};
use layout::{FieldType, Layout, TextElement};
pub use places::{middle as place_middle, width as places_width};

actions!(
    text_field,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Enter,
        NewLine,
        Cancel,
        ShowCharacterPalette,
    ]
);

/// The key context a field sets, for bindings that apply in fields within something else.
pub const CONTEXT: &str = "KuvoTextField";

/// The keys a text field answers to. Called from [`crate::bind_keys`].
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    let mut bindings = vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("shift-enter", NewLine, c),
        KeyBinding::new("escape", Cancel, c),
    ];
    // The Mac moves by word with Option and by line with Command; other systems use Control
    // for words and Home and End for lines.
    #[cfg(target_os = "macos")]
    bindings.extend([
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("alt-delete", DeleteWordRight, c),
        KeyBinding::new("cmd-backspace", DeleteToLineStart, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-left", LineStart, c),
        KeyBinding::new("cmd-right", LineEnd, c),
        KeyBinding::new("cmd-shift-left", SelectLineStart, c),
        KeyBinding::new("cmd-shift-right", SelectLineEnd, c),
        KeyBinding::new("cmd-up", DocStart, c),
        KeyBinding::new("cmd-down", DocEnd, c),
        KeyBinding::new("cmd-shift-up", SelectDocStart, c),
        KeyBinding::new("cmd-shift-down", SelectDocEnd, c),
        KeyBinding::new("ctrl-a", LineStart, c),
        KeyBinding::new("ctrl-e", LineEnd, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
    ]);
    #[cfg(not(target_os = "macos"))]
    bindings.extend([
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, c),
        KeyBinding::new("ctrl-delete", DeleteWordRight, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
        KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
        KeyBinding::new("ctrl-y", Redo, c),
    ]);
    cx.bind_keys(bindings);
}

/// What a field tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextFieldEvent {
    /// The text changed.
    Changed,
    /// Return was pressed in a field that submits. Carries the text except for history-free fields.
    Submit(String),
    /// Escape was pressed.
    Cancel,
}

/// ↑ pressed on a field's first line, or ↓ on its last (as it's drawn: a wrapped line's rows
/// count), told to its owner after the caret moved as it always does: a composer steps through
/// the messages sent before from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PastEdge {
    Up,
    Down,
}

/// What ⌘V brought to a field that takes files (`takes_files`), in place of pasting text: files
/// copied in the Finder, or a picture without text (a copied screenshot, an image copied from a
/// browser or Preview). Its owner attaches them.
#[derive(Clone, Debug, PartialEq)]
pub enum Pasted {
    Files(Vec<PathBuf>),
    Picture(Image),
}

impl Pasted {
    /// What a clipboard holds that a field taking files attaches, rather than pasting as text:
    /// copied files first (their names, which come with them as text, aren't pasted), then a
    /// picture that came without text. `None` for text.
    pub fn from_clipboard(item: &ClipboardItem) -> Option<Pasted> {
        let entries = item.entries();
        let files: Vec<PathBuf> = entries
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        if !files.is_empty() {
            return Some(Pasted::Files(files));
        }
        let text = entries.iter().any(|entry| matches!(entry, ClipboardEntry::String(text) if !text.text().is_empty()));
        if text {
            return None;
        }
        entries.iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(Pasted::Picture(image.clone())),
            _ => None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    /// An input method committing its composition: the undo step was taken when it began.
    Commit,
    Other,
}

#[derive(Clone)]
struct Snapshot {
    content: String,
    selection: Range<usize>,
    pasted: Vec<Range<usize>>,
}

/// Where a position in the text is after `edit` replaced `range` with `new` bytes: before it, the
/// same; after it, moved by what it added or took; inside what it replaced, after what it wrote
/// (`end`: before it). So a part's start before an insertion at it moves with it, and its end
/// doesn't.
fn moved(at: usize, range: &Range<usize>, new: usize, end: bool) -> usize {
    if at < range.start || (end && at == range.start) {
        at
    } else if at >= range.end {
        at - range.end + range.start + new
    } else if end {
        range.start
    } else {
        range.start + new
    }
}

/// `parts` after an edit replaced `range` with `new` bytes: each moved with the words around it,
/// longer or shorter for what was written or taken inside it; one taken whole is gone.
fn moved_parts(parts: &mut Vec<Range<usize>>, range: &Range<usize>, new: usize) {
    for part in parts.iter_mut() {
        *part = moved(part.start, range, new, false)..moved(part.end, range, new, true);
    }
    parts.retain(|part| part.start < part.end);
}

/// An editable source range represented by a block, such as an attached picture.
#[derive(Clone)]
pub struct InlineBlock {
    pub range: Range<usize>,
    pub height: std::rc::Rc<dyn Fn(Pixels) -> Pixels>,
    pub draw: std::rc::Rc<dyn Fn(Pixels, &App) -> AnyElement>,
}

/// A part of the text drawn as a chip in its line (a picture's name, "[Image 1]", drawn as an
/// "Image 1" pill): the caret never lands inside it, and one Backspace or Delete takes it whole.
/// `shown` is what's drawn in its place, as many bytes as `range` (so every offset is the
/// text's); its first character is a gap the pill begins after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Atom {
    pub range: Range<usize>,
    pub shown: String,
    /// Which it is, said back when an edit takes it (`AtomsRemoved`).
    pub key: usize,
}

/// Finds a text's atoms, in order (`TextField::set_atoms`).
pub type FindAtoms = std::rc::Rc<dyn Fn(&str) -> Vec<Atom>>;

/// A name's pill (an attachment's, "crash.log"): out into the gap either side of its words, in from
/// its line's top and bottom, its words in the accent. A field's chips and a sent message's names
/// ([`crate::selection::name_chip`]) are drawn by these alike.
pub(crate) mod name_pill {
    use gpui::{Bounds, Hsla, Pixels, point, px, size};

    /// How far the pill reaches past its words at each side, into the gap around them.
    pub const OUT: Pixels = px(4.);
    pub const RADIUS: Pixels = px(5.);

    /// The pill around a line's `words` (as laid out, its line's height).
    pub fn around(words: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds::new(point(words.origin.x - OUT, words.origin.y + px(1.)), size(words.size.width + OUT * 2., words.size.height - px(2.)))
    }

    pub fn fill(colors: &crate::theme::Colors) -> Hsla {
        colors.accent.opacity(0.12)
    }
}

/// What an edit took whole of the field's atoms (Backspace over a chip, a cut), by their keys:
/// its owner lets go of what they stood for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtomsRemoved(pub Vec<usize>);

#[derive(Clone)]
pub struct FieldLink {
    pub range: Range<usize>,
    pub open: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
}

/// A text field. Create it with `cx.new(|cx| TextField::new(cx))`, then render the entity.
pub struct TextField {
    focus: FocusHandle,
    counted_by_owner: bool,
    within: Option<SharedString>,
    content: String,
    placeholder: SharedString,
    /// Words offered in the placeholder's place, whole ([`TextField::set_offer`]).
    offer: Option<SharedString>,
    /// Its text as it's laid out in this frame, and the room an offer opened ([`TextField::offer_room`]).
    laid: Option<gpui::LayoutId>,
    offer_room: Pixels,
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    /// `None` for one line; `Some((min, max))` lines for a growing field.
    lines: Option<(usize, usize)>,
    markdown: Option<markdown::Editor>,
    editor_height: Option<(Pixels, bool)>,
    decoration_text: String,
    inline_blocks: Vec<InlineBlock>,
    links: Vec<FieldLink>,
    find_atoms: Option<FindAtoms>,
    /// What was pasted that its owner marks (`marks_pastes`), where it is now: in order, apart.
    pasted: Vec<Range<usize>>,
    marks_pastes: Option<std::rc::Rc<dyn Fn(&str) -> bool>>,
    /// Return submits rather than adding a line.
    submits: bool,
    /// The type its text is set in.
    kind: FieldType,
    /// Drawn without its own border and fill (inside a composer card).
    bare: bool,
    centered: bool,
    /// Inside a [`crate::TextInput`], which draws its frame and its error.
    in_frame: bool,
    /// Drawn as the text it is, on a card it's part of.
    inline: bool,
    disabled: bool,
    /// Its text can be selected and copied but not changed.
    read_only: bool,
    /// What's wrong with the text, shown under the field with a red edge.
    error: Option<SharedString>,
    /// Drawn as dots and never copied (a key).
    masked: bool,
    secret: bool,
    without_history: bool,
    /// A code's group size (`grouped`), and how many groups are drawn as places (`in_places`).
    grouped: Option<usize>,
    places: Option<usize>,
    /// Pasted files and pictures go to its owner (`Pasted`).
    takes_files: bool,
    layout: Option<Layout>,
    /// Where Up and Down aim, so moving through short lines keeps the column.
    goal_x: Option<Pixels>,
    scroll: Pixels,
    reveal_caret: bool,
    selecting: bool,
    /// Where its text was last laid out, in the window.
    bounds: Option<Bounds<Pixels>>,
    /// Where a held drag's pointer is, and the scrolling that goes on while it's past the top or
    /// bottom of many lines.
    drag_at: Option<Point<Pixels>>,
    edge_scroll: Option<gpui::Task<()>>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: EditKind,
    caret_visible: bool,
    blink_enabled: bool,
    blink_task: Option<gpui::Task<()>>,
    blink_subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<TextFieldEvent> for TextField {}
impl EventEmitter<Pasted> for TextField {}
impl EventEmitter<AtomsRemoved> for TextField {}
impl EventEmitter<PastEdge> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Every field there is, so what's written in one can be found ([`written_in`]).
#[derive(Default)]
struct Fields(Vec<gpui::WeakEntity<TextField>>, usize);

impl gpui::Global for Fields {}

/// The fields a person wrote something in that its owner hasn't taken since (by setting its text): it's
/// nowhere else. Each by what it's in, where that has a name ([`TextField::within`]). What's only looked for (a
/// search, a filter) doesn't count, nor a field whose owner says itself what's written
/// ([`TextField::counted_by_owner`]).
pub fn written_in(cx: &App) -> Vec<Option<SharedString>> {
    let fields = cx.try_global::<Fields>().into_iter().flat_map(|fields| fields.0.iter().filter_map(gpui::WeakEntity::upgrade));
    fields.filter_map(|field| {
        let field = field.read(cx);
        let looks_for = ["Search", "Filter"].iter().any(|word| field.placeholder.starts_with(word));
        (!field.counted_by_owner && !looks_for && !field.undo.is_empty() && !field.content.trim().is_empty()).then(|| field.within.clone())
    })
    .collect()
}

impl Drop for TextField {
    fn drop(&mut self) {
        if self.without_history {
            self.content.zeroize();
        }
    }
}

/// `text`'s letters and numbers in capitals, in groups of `size` with a dash between, and where a
/// caret at `caret` in it stands there: right after the letter it was after.
fn in_groups(text: &str, caret: usize, size: usize, room: Option<usize>) -> (String, usize) {
    let letters = |text: &str| text.chars().filter(char::is_ascii_alphanumeric).count();
    // (What there's no room for is what was just written, right before the caret.)
    let (over, before) = (room.map_or(0, |room| letters(text).saturating_sub(room)), letters(&text[..caret]));
    let left_out = before.saturating_sub(over)..before;
    let mut grouped = String::with_capacity(text.len() + text.len() / size + 1);
    let (mut count, mut at) = (0, 0);
    for (nth, (ix, letter)) in text.char_indices().filter(|(_, letter)| letter.is_ascii_alphanumeric()).enumerate() {
        if left_out.contains(&nth) {
            continue;
        }
        if count > 0 && count % size == 0 {
            grouped.push('-');
        }
        grouped.push(letter.to_ascii_uppercase());
        count += 1;
        if ix < caret {
            at = grouped.len();
        }
    }
    (grouped, at)
}

impl TextField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let fields = cx.default_global::<Fields>();
        // (Those that are gone go now and then, not each time.)
        if fields.0.len() >= fields.1 {
            fields.0.retain(|field| field.upgrade().is_some());
            fields.1 = 2 * fields.0.len() + 64;
        }
        fields.0.push(this);
        Self {
            counted_by_owner: false,
            within: None,
            focus: cx.focus_handle().tab_stop(true),
            content: String::new(),
            placeholder: SharedString::default(),
            offer: None,
            laid: None,
            offer_room: px(0.),
            selection: 0..0,
            reversed: false,
            marked: None,
            lines: None,
            markdown: None,
            editor_height: None,
            decoration_text: String::new(),
            inline_blocks: Vec::new(),
            links: Vec::new(),
            find_atoms: None,
            pasted: Vec::new(),
            marks_pastes: None,
            submits: true,
            kind: FieldType::default(),
            bare: false,
            centered: false,
            in_frame: false,
            inline: false,
            disabled: false,
            read_only: false,
            error: None,
            masked: false,
            secret: false,
            without_history: false,
            grouped: None,
            places: None,
            takes_files: false,
            layout: None,
            goal_x: None,
            scroll: px(0.),
            reveal_caret: false,
            selecting: false,
            bounds: None,
            drag_at: None,
            edge_scroll: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: EditKind::Other,
            caret_visible: true,
            blink_enabled: false,
            blink_task: None,
            blink_subscriptions: Vec::new(),
        }
    }

    // Only the active field owns a timer. Replacing its task cancels the previous
    // deadline, so input always gets a fresh, solid half second.
    fn reset_blink(&mut self, cx: &mut Context<Self>) {
        self.caret_visible = true;
        self.blink_task = None;
        if !self.blink_enabled {
            return;
        }
        self.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |this, cx| {
                    this.caret_visible = !this.caret_visible;
                    cx.notify();
                }).is_err() {
                    break;
                }
            }
        }));
    }

    fn sync_blink(&mut self, window: &Window, cx: &mut Context<Self>) {
        let enabled = self.focus.is_focused(window) && window.is_window_active() && !self.disabled && !self.previewing();
        if self.blink_enabled != enabled {
            self.blink_enabled = enabled;
            self.reset_blink(cx);
            cx.notify();
        }
    }

    /// Changes what it says while it's empty.
    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    pub fn placeholder_text(&self) -> &str {
        &self.placeholder
    }

    /// Preview up to two rows in place of the placeholder while the field is empty.
    /// The whole offer stays available to write into the field.
    pub fn set_offer(&mut self, words: Option<SharedString>, cx: &mut Context<Self>) {
        if self.offer != words {
            self.offer = words;
            cx.notify();
        }
    }

    /// The offer, while it's what the field shows.
    pub fn offered(&self) -> Option<&SharedString> {
        self.offer.as_ref().filter(|_| self.content.is_empty() && self.marked.is_none())
    }

    /// How much taller than one line an offer made the field, for what's laid out over it to stay
    /// where it was. Kept once the offer is written, for as long as the text is that tall. Asked in
    /// a frame that lays the field out, after its layout and before what's over it.
    pub fn offer_room(&mut self, window: &mut Window) -> Pixels {
        let Some(laid) = self.laid.take() else { return px(0.) };
        let more = (window.layout_bounds(laid).size.height - self.kind.size.line_height()).max(px(0.));
        self.offer_room = if self.offered().is_some() {
            more
        } else if self.content.is_empty() {
            px(0.)
        } else {
            self.offer_room.min(more)
        };
        self.offer_room
    }

    /// What it's in, as a person is told that what's written there would be lost ("New Item").
    pub fn within(mut self, name: impl Into<SharedString>) -> Self {
        self.within = Some(name.into());
        self
    }

    pub fn set_within(&mut self, name: Option<SharedString>) {
        self.within = name;
    }

    pub fn named_in(&self) -> Option<SharedString> {
        self.within.clone()
    }

    /// Its owner says itself whether what's written in it is kept elsewhere ([`written_in`]).
    pub fn counted_by_owner(mut self) -> Self {
        self.counted_by_owner = true;
        self
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// Set as a title: the page's title size, in the medium weight (what names a thing being
    /// written, over the body under it).
    pub fn title(mut self) -> Self {
        self.kind = FieldType { size: crate::theme::TypeSize::Title, weight: Some(crate::theme::MEDIUM), ..Default::default() };
        self
    }

    /// Its one line in the middle of its width, the caret with it, for a name under a face. One too
    /// long for it scrolls as any does.
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    /// Set in the monospaced face, for what's read character by character (a key, a code).
    pub fn mono(mut self) -> Self {
        self.kind.mono = true;
        self
    }

    /// Grows from `min` to `max` lines with its text, then scrolls.
    pub fn multi_line(mut self, min: usize, max: usize) -> Self {
        self.lines = Some((min.max(1), max.max(min.max(1))));
        self
    }

    /// Caps the editor viewport, or fills it when enlarged.
    pub fn set_editor_height(&mut self, height: Pixels, fill: bool) {
        self.editor_height = Some((height, fill));
    }

    pub fn set_decorations(&mut self, text: String, inline_blocks: Vec<InlineBlock>, links: Vec<FieldLink>) {
        self.decoration_text = text;
        self.inline_blocks = inline_blocks;
        self.links = links;
    }

    fn blocks(&self) -> &[InlineBlock] {
        if self.content == self.decoration_text { &self.inline_blocks } else { &[] }
    }

    /// Keeps where text pasted that `which` marks is (a long log, some code), as the text around it
    /// changes, and what's written inside it changes with it (`pasted`).
    pub fn marks_pastes(mut self, which: impl Fn(&str) -> bool + 'static) -> Self {
        self.marks_pastes = Some(std::rc::Rc::new(which));
        self
    }

    /// Where the marked pastes are in the text now, in order.
    pub fn pasted(&self) -> Vec<Range<usize>> {
        self.pasted.clone()
    }

    /// Marks `pasted` in the text as pastes (each inside it, on character bounds, after the one
    /// before it; one that isn't is left out), as text set again keeps what was marked in it.
    pub fn set_pasted(&mut self, pasted: impl IntoIterator<Item = Range<usize>>) {
        let mut after = 0;
        self.pasted = pasted
            .into_iter()
            .filter(|part| {
                let fits = part.start >= after && part.start < part.end && part.end <= self.content.len() && self.content.is_char_boundary(part.start) && self.content.is_char_boundary(part.end);
                if fits {
                    after = part.end;
                }
                fits
            })
            .collect();
    }

    /// Draws the parts `find` finds as chips (`Atom`), found again as the text changes.
    pub fn set_atoms(&mut self, find: FindAtoms, cx: &mut Context<Self>) {
        self.find_atoms = Some(find);
        cx.notify();
    }

    /// The text's atoms now (none in a masked field); an atom's `shown` of another length is left as text.
    pub fn atoms(&self) -> Vec<Atom> {
        match &self.find_atoms {
            Some(find) if !self.masked => find(&self.content).into_iter().filter(|atom| atom.shown.len() == atom.range.len() && self.content.get(atom.range.clone()).is_some()).collect(),
            _ => Vec::new(),
        }
    }

    /// The text as drawn: each atom's `shown` in its place.
    fn shown_text(&self, atoms: &[Atom]) -> String {
        let mut text = self.content.clone();
        for atom in atoms {
            text.replace_range(atom.range.clone(), &atom.shown);
        }
        text
    }

    fn links(&self) -> &[FieldLink] {
        if self.content == self.decoration_text { &self.links } else { &[] }
    }

    pub fn replace_selection(&mut self, words: &str, cx: &mut Context<Self>) {
        self.edit(self.selection.clone(), words, EditKind::Other, cx);
    }

    /// Whether Return submits (the default) or adds a line.
    pub fn submits_on_enter(mut self, submits: bool) -> Self {
        self.submits = submits;
        self
    }

    /// Changes whether Return submits or adds a line.
    pub fn set_submits_on_enter(&mut self, submits: bool) {
        self.submits = submits;
    }

    /// ⌘V of files or a picture is handed to its owner as [`Pasted`] (to attach), not pasted.
    pub fn takes_files(mut self) -> Self {
        self.takes_files = true;
        self
    }

    /// The same, changed on a field that's made: off, ⌘V pastes text as any field's.
    pub fn set_takes_files(&mut self, takes: bool) {
        self.takes_files = takes;
    }

    /// Drawn as a dot a character, and never copied or cut: for a key or a password.
    pub fn masked(self) -> Self {
        self.secret(true)
    }

    /// A note can be visible from the start and still needs a private clipboard.
    pub fn secret(mut self, masked: bool) -> Self {
        self.secret = true;
        self.masked = masked;
        self
    }

    /// Holds a code in capitals and groups of `size` with a dash between (XXXX-XXXX-XXXX), as it's
    /// typed, pasted or set: only its letters and numbers count, and the caret stays among them.
    pub fn grouped(mut self, size: usize) -> Self {
        self.grouped = Some(size);
        self
    }

    /// For short-lived secret input. Never retain edits or pasted values for undo.
    pub fn without_history(mut self) -> Self {
        self.without_history = true;
        self
    }

    /// Hides what's typed as dots (and never copies or cuts it), or shows it again.
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        self.secret |= masked;
        self.masked = masked;
        cx.notify();
    }

    /// Drawn without its own border and fill, for use inside a card such as the composer.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Drawn inside a [`crate::TextInput`] (or a [`crate::SearchField`]): without a frame of its
    /// own, its error under the frame rather than under its text.
    pub fn in_frame(mut self) -> Self {
        self.bare = true;
        self.in_frame = true;
        self
    }

    /// Drawn as the text it is, in the card it's part of: a wash under the pointer says it can be
    /// changed, and while it's written in the caret alone says so. What's wrong with it turns its
    /// words red, and its owner says it. As tall as its text.
    pub fn inline(mut self) -> Self {
        self.bare = true;
        self.in_frame = true;
        self.inline = true;
        self
    }

    /// Set in `size`.
    pub fn sized(mut self, size: crate::theme::TypeSize) -> Self {
        self.kind.size = size;
        self
    }

    /// Set in the medium weight.
    pub fn medium(mut self) -> Self {
        self.kind.weight = Some(crate::theme::MEDIUM);
        self
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        self.focus = self.focus.clone().tab_stop(!disabled);
        if disabled {
            self.blink_enabled = false;
            self.reset_blink(cx);
        }
        cx.notify();
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Its text can be selected and copied, but not changed (a value the box keeps, shown to copy).
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        cx.notify();
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Shows what's wrong with the text under the field, or clears it with `None`.
    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    /// What's wrong with the text, as shown under the field.
    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// An empty field may still have an input method composition or recoverable edits.
    pub fn has_edits(&self) -> bool {
        !self.content.is_empty() || self.marked.is_some() || !self.undo.is_empty() || !self.redo.is_empty()
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// The selected range, in bytes.
    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    /// Move a value out without cloning it, clearing the field and its editing state.
    pub fn take_text(&mut self, cx: &mut Context<Self>) -> String {
        let text = std::mem::take(&mut self.content);
        self.set_text("", cx);
        text
    }

    /// Replaces the text and puts the caret at its end.
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let mut input = text.into();
        if self.without_history {
            self.content.zeroize();
            self.layout = None;
        }
        self.content = self.normalize(&input);
        if self.without_history {
            input.zeroize();
        }
        if self.content.is_empty() && let Some(editor) = &self.markdown {
            // A cleared comment or new item starts ready to write again.
            self.markdown = Some(editor.emptied());
        }
        self.selection = self.content.len()..self.content.len();
        self.regroup();
        // (A new text's caret keeps no column from the one before.)
        self.goal_x = None;
        self.marked = None;
        self.pasted.clear();
        self.undo.clear();
        self.redo.clear();
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    /// Replaces the text and puts the caret at its start, scrolled to its top: what's opened to be
    /// read from the start (an item's description), not added to.
    pub fn set_text_at_start(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.set_text(text, cx);
        self.selection = 0..0;
        self.reversed = false;
        self.scroll = px(0.);
    }

    /// Replaces the text by its owner's hand (pictures' names renumbered as one goes), the caret
    /// kept where it was among the words around it, never inside a chip. Like `set_text`, it
    /// isn't undone (undo would bring back a name for a picture that's gone).
    pub fn rewrite(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = self.normalize(&text.into());
        if text == self.content {
            return;
        }
        // What's the same at the start and the end: a caret in either keeps its place in it.
        let prefix = self.content.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
        let room = self.content.len().min(text.len()) - prefix;
        let suffix = self.content.bytes().rev().zip(text.bytes().rev()).take(room).take_while(|(a, b)| a == b).count();
        let (old, new) = (self.content.len(), text.len());
        let place = |at: usize| if at <= prefix { at } else if at >= old - suffix { at + new - old } else { prefix };
        let (start, end) = (place(self.selection.start), place(self.selection.end));
        moved_parts(&mut self.pasted, &(prefix..old - suffix), new - suffix - prefix);
        self.content = text;
        let clamp = |mut ix: usize, content: &str| {
            ix = ix.min(content.len());
            while !content.is_char_boundary(ix) {
                ix -= 1;
            }
            ix
        };
        self.selection = clamp(start, &self.content)..clamp(end, &self.content);
        if let Some(atom) = self.atoms().into_iter().find(|atom| self.selection.start > atom.range.start && self.selection.start < atom.range.end) {
            self.selection = atom.range.start..atom.range.start;
        }
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.last_edit = EditKind::Other;
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    /// Writes `words` where you're writing (in place of what's selected), set apart from the words
    /// beside them by a space, the caret after them: as a picture attached names itself.
    pub fn write(&mut self, words: &str, cx: &mut Context<Self>) {
        let range = self.selection.clone();
        let before = self.content[..range.start].chars().next_back();
        let after = self.content[range.end..].chars().next();
        let lead = if before.is_some_and(|c| !c.is_whitespace()) { " " } else { "" };
        let trail = if after.is_some_and(char::is_whitespace) { "" } else { " " };
        self.edit(range, &format!("{lead}{words}{trail}"), EditKind::Other, cx);
    }

    /// Selects a range of the text, in bytes (clamped to the text and to character bounds).
    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let clamp = |mut ix: usize| {
            ix = ix.min(self.content.len());
            while !self.content.is_char_boundary(ix) {
                ix -= 1;
            }
            ix
        };
        self.selection = clamp(range.start)..clamp(range.end.max(range.start));
        self.reversed = false;
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.notify();
    }

    /// Brings the shaped layout up to date with the text, if it changed since the last paint,
    /// so positions asked for before the next frame are right.
    fn refresh_layout(&mut self, window: &Window) {
        let marked = self.marked.clone();
        if self.layout.as_ref().is_some_and(|l| l.text != self.content) {
            let shown = if self.masked { String::new() } else { self.shown_text(&self.atoms()) };
            if let Some(layout) = self.layout.as_mut() {
                layout.reshape(&self.content, &shown, marked.as_ref(), window);
            }
        }
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selection.start } else { self.selection.end }
    }

    // Moving and selecting.

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.content.len());
        let offset = self.blocks().iter().find(|block| offset > block.range.start && offset < block.range.end).map_or(offset, |block| block.range.start);
        // (Never inside a chip: before or after it, whichever's nearer.)
        let offset = self.atoms().into_iter().find(|atom| offset > atom.range.start && offset < atom.range.end).map_or(offset, |atom| if offset - atom.range.start <= atom.range.end - offset { atom.range.start } else { atom.range.end });
        // Moving the caret ends a run of typing: the next word is its own undo step.
        self.last_edit = EditKind::Other;
        self.selection = offset..offset;
        self.reversed = false;
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.content.len());
        self.last_edit = EditKind::Other;
        if self.reversed {
            self.selection.start = offset;
        } else {
            self.selection.end = offset;
        }
        if self.selection.end < self.selection.start {
            self.reversed = !self.reversed;
            self.selection = self.selection.end..self.selection.start;
        }
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.notify();
    }

    fn previous_grapheme(&self, offset: usize) -> usize {
        if let Some(block) = self.blocks().iter().find(|block| block.range.start < offset && offset <= block.range.end) {
            return block.range.start;
        }
        if let Some(atom) = self.atoms().into_iter().find(|atom| atom.range.start < offset && offset <= atom.range.end) {
            return atom.range.start;
        }
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(ix, _)| (ix < offset).then_some(ix))
            .unwrap_or(0)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        if let Some(block) = self.blocks().iter().find(|block| block.range.start <= offset && offset < block.range.end) {
            return block.range.end;
        }
        if let Some(atom) = self.atoms().into_iter().find(|atom| atom.range.start <= offset && offset < atom.range.end) {
            return atom.range.end;
        }
        self.content
            .grapheme_indices(true)
            .find_map(|(ix, _)| (ix > offset).then_some(ix))
            .unwrap_or(self.content.len())
    }

    /// The start of the word before an offset, skipping spaces and punctuation, as on a Mac.
    fn previous_word(&self, offset: usize) -> usize {
        // A key is one word, as in a password field: its shape isn't given away.
        if self.masked {
            return 0;
        }
        self.content
            .split_word_bound_indices()
            .rfind(|(ix, word)| *ix < offset && word.chars().any(char::is_alphanumeric))
            .map(|(ix, _)| ix)
            .unwrap_or(0)
    }

    fn next_word(&self, offset: usize) -> usize {
        if self.masked {
            return self.content.len();
        }
        self.content
            .split_word_bound_indices()
            .find(|(ix, word)| ix + word.len() > offset && word.chars().any(char::is_alphanumeric))
            .map(|(ix, word)| ix + word.len())
            .unwrap_or(self.content.len())
    }

    fn word_around(&self, offset: usize) -> Range<usize> {
        if self.masked {
            return 0..self.content.len();
        }
        self.content
            .split_word_bound_indices()
            .find(|(ix, word)| *ix <= offset && offset < ix + word.len())
            .map(|(ix, word)| ix..ix + word.len())
            .unwrap_or(offset..offset)
    }

    /// The start and end of the line an offset is on: the visual row in a wrapped field, the
    /// paragraph otherwise.
    fn line_around(&self, offset: usize) -> Range<usize> {
        let paragraph_start = self.content[..offset].rfind('\n').map_or(0, |ix| ix + 1);
        let paragraph_end = self.content[offset..].find('\n').map_or(self.content.len(), |ix| offset + ix);
        let Some(layout) = self.layout.as_ref().filter(|l| l.text == self.content) else {
            return paragraph_start..paragraph_end;
        };
        let ix = layout.starts.partition_point(|s| *s <= offset).saturating_sub(1);
        let Some(line) = layout.lines.get(ix) else {
            return paragraph_start..paragraph_end;
        };
        let local = offset - layout.starts[ix];
        let rows = Layout::row_starts(line);
        let row = rows.partition_point(|s| *s <= local).saturating_sub(1);
        let start = layout.starts[ix] + rows[row];
        let end = rows.get(row + 1).map_or(paragraph_end, |s| layout.starts[ix] + s);
        start..end
    }

    fn vertical(&mut self, rows: f32, cx: &mut Context<Self>) -> Option<usize> {
        let layout = self.layout.as_ref().filter(|l| l.text == self.content)?;
        let at = layout.position_for(self.cursor());
        let x = *self.goal_x.get_or_insert(at.x);
        let y = layout.vertical_y(at.y, rows);
        let target = if y < px(0.) {
            0
        } else if y >= layout.content_height {
            self.content.len()
        } else {
            layout.offset_for(gpui::point(x, y))
        };
        cx.notify();
        Some(target)
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selection.is_empty() { self.previous_grapheme(self.cursor()) } else { self.selection.start };
        self.goal_x = None;
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selection.is_empty() { self.next_grapheme(self.cursor()) } else { self.selection.end };
        self.goal_x = None;
        self.move_to(to, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        // (Not while an input method composes: its keys are its own.)
        let first = self.marked.is_none() && self.line_around(self.cursor()).start == 0;
        let to = self.vertical(-1., cx).unwrap_or(0);
        let goal = self.goal_x;
        self.move_to(to, cx);
        self.goal_x = goal;
        if first {
            cx.emit(PastEdge::Up);
        }
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        let last = self.marked.is_none() && self.line_around(self.cursor()).end == self.content.len();
        let to = self.vertical(1., cx).unwrap_or(self.content.len());
        let goal = self.goal_x;
        self.move_to(to, cx);
        self.goal_x = goal;
        if last {
            cx.emit(PastEdge::Down);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.previous_grapheme(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select_to(self.next_grapheme(self.cursor()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        let to = self.vertical(-1., cx).unwrap_or(0);
        self.select_to(to, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        let to = self.vertical(1., cx).unwrap_or(self.content.len());
        self.select_to(to, cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.previous_word(self.cursor()), cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.next_word(self.cursor()), cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word(self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word(self.cursor()), cx);
    }

    fn line_start(&mut self, _: &LineStart, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        self.goal_x = None;
        self.move_to(self.line_around(self.cursor()).start, cx);
    }

    /// Where the line the caret is on ends. At a soft wrap, the row's end is the next row's
    /// start, so stop just before it (on the space a wrap usually breaks at).
    fn line_end_offset(&self) -> usize {
        let end = self.line_around(self.cursor()).end;
        if end < self.content.len() && !self.content[end..].starts_with('\n') {
            self.previous_grapheme(end).max(self.cursor())
        } else {
            end
        }
    }

    fn line_end(&mut self, _: &LineEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        self.goal_x = None;
        self.move_to(self.line_end_offset(), cx);
    }

    fn select_line_start(&mut self, _: &SelectLineStart, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        self.select_to(self.line_around(self.cursor()).start, cx);
    }

    fn select_line_end(&mut self, _: &SelectLineEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        self.select_to(self.line_end_offset(), cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(0, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.move_to(self.content.len(), cx);
    }

    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, cx);
    }

    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = 0..self.content.len();
        self.reversed = false;
        cx.notify();
    }

    // Editing.

    /// Replaces a range with text: every edit, typed, pasted or from an input method, comes
    /// through here so undo and the change event see it.
    fn edit(&mut self, range: Range<usize>, text: &str, kind: EditKind, cx: &mut Context<Self>) {
        if self.disabled || self.read_only {
            return;
        }
        let mut range = range;
        // (Only a code's dash deleted: the letter past it, or it would come straight back.)
        if self.grouped.is_some() && text.is_empty() && self.content.get(range.clone()) == Some("-") {
            if self.cursor() == range.end {
                range.start = self.previous_grapheme(range.start);
            } else {
                range.end = self.next_grapheme(range.end);
            }
        }
        for block in self.blocks() {
            if range.start < block.range.end && range.end > block.range.start {
                range.start = range.start.min(block.range.start);
                range.end = range.end.max(block.range.end);
            }
        }
        // An edit that reaches into a chip takes it whole.
        let mut removed = Vec::new();
        for atom in self.atoms() {
            if range.start < atom.range.end && range.end > atom.range.start {
                range.start = range.start.min(atom.range.start);
                range.end = range.end.max(atom.range.end);
                removed.push(atom.key);
            }
        }
        let mut text = self.normalize(text);
        let coalesce = kind == EditKind::Typing
            && self.last_edit == EditKind::Typing
            && range.is_empty()
            && !text.contains(char::is_whitespace);
        if !coalesce && kind != EditKind::Commit {
            self.push_undo();
        }
        self.redo.clear();
        self.last_edit = if kind == EditKind::Commit { EditKind::Other } else { kind };
        self.replace_content(range.clone(), &text);
        moved_parts(&mut self.pasted, &range, text.len());
        let caret = range.start + text.len();
        if self.without_history {
            text.zeroize();
        }
        self.selection = caret..caret;
        self.regroup();
        self.reversed = false;
        self.marked = None;
        self.goal_x = None;
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.emit(TextFieldEvent::Changed);
        if !removed.is_empty() {
            // (What a chip stood for goes with it: undo would bring back a name for nothing.)
            self.undo.clear();
            self.redo.clear();
            cx.emit(AtomsRemoved(removed));
        }
        cx.notify();
    }

    // Replacing or shortening a secret must also wipe the previous allocation.
    fn replace_content(&mut self, range: Range<usize>, text: &str) {
        if self.without_history {
            let mut next = String::with_capacity(self.content.len() - range.len() + text.len());
            next.push_str(&self.content[..range.start]);
            next.push_str(text);
            next.push_str(&self.content[range.end..]);
            self.content.zeroize();
            self.content = next;
        } else {
            self.content.replace_range(range, text);
        }
    }

    /// Puts a code back in its groups after a change, the caret after the same letter as before
    /// (none is changed while an input method composes: it's grouped as that's committed).
    fn regroup(&mut self) {
        let Some(size) = self.grouped else { return };
        let (mut next, caret) = in_groups(&self.content, self.selection.end, size, self.places.map(|groups| groups * size));
        if next != self.content {
            std::mem::swap(&mut self.content, &mut next);
        }
        if self.without_history {
            next.zeroize();
        }
        self.selection = caret..caret;
    }

    /// Text as this field holds it, however it arrives (typed, pasted, set, or from an input
    /// method): a one-line field turns line breaks into spaces; carriage returns are dropped.
    fn normalize(&self, text: &str) -> String {
        if self.lines.is_none() { text.replace(['\n', '\r'], " ") } else { text.replace('\r', "") }
    }

    /// Keeps the state before an edit, so it can be undone. The history is capped by the
    /// text it holds (8 MB), not by a count: a few huge pastes can't grow it without bound,
    /// and many small edits still go back a long way.
    fn push_undo(&mut self) {
        if self.without_history {
            return;
        }
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        self.undo.push(Snapshot { content: self.content.clone(), selection: self.selection.clone(), pasted: self.pasted.clone() });
        let mut total: usize = self.undo.iter().map(|s| s.content.len()).sum();
        while total > MAX_BYTES && self.undo.len() > 1 {
            total -= self.undo.remove(0).content.len();
        }
    }

    fn delete_or(&mut self, fallback: impl FnOnce(&Self) -> Range<usize>, cx: &mut Context<Self>) {
        let range = if self.selection.is_empty() { fallback(self) } else { self.selection.clone() };
        if !range.is_empty() {
            self.edit(range, "", EditKind::Other, cx);
        }
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_or(|this| this.previous_grapheme(this.cursor())..this.cursor(), cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_or(|this| this.cursor()..this.next_grapheme(this.cursor()), cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_or(|this| this.previous_word(this.cursor())..this.cursor(), cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.delete_or(|this| this.cursor()..this.next_word(this.cursor()), cx);
    }

    fn delete_to_line_start(&mut self, _: &DeleteToLineStart, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_layout(window);
        self.delete_or(
            |this| {
                let start = this.line_around(this.cursor()).start;
                // At the very start of a line, take the newline before it, as a Mac does.
                let start = if start == this.cursor() { this.previous_grapheme(start) } else { start };
                start..this.cursor()
            },
            cx,
        );
    }

    fn copy_selection(&self, cx: &mut App) -> bool {
        if self.masked || self.selection.is_empty() {
            return false;
        }
        let text = &self.content[self.selection.clone()];
        if self.secret {
            return secret_clipboard::write(text, cx);
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        true
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if self.copy_selection(cx) {
            self.edit(self.selection.clone(), "", EditKind::Other, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        if self.takes_files && !self.disabled && !self.read_only
            && let Some(pasted) = Pasted::from_clipboard(&item)
        {
            cx.emit(pasted);
            return;
        }
        if let Some(mut text) = item.text() {
            self.paste_text(&text, cx);
            if self.without_history {
                text.zeroize();
            }
        }
    }

    /// Writes pasted `text` in place of what's selected, marked where its owner marks it.
    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let length = self.marks_pastes.as_ref().map_or(0, |_| self.normalize(text).len());
        self.edit(self.selection.clone(), text, EditKind::Other, cx);
        if self.marks_pastes.as_ref().is_some_and(|marks| marks(text)) && !self.disabled {
            let end = self.selection.end;
            let part = end - length..end;
            // (Pasted inside one already marked, it's part of that one.)
            if !self.pasted.iter().any(|each| each.start <= part.start && part.end <= each.end) {
                let at = self.pasted.iter().position(|each| each.start >= part.end).unwrap_or(self.pasted.len());
                self.pasted.insert(at, part);
            }
        }
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.read_only {
            return;
        }
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(Snapshot { content: self.content.clone(), selection: self.selection.clone(), pasted: self.pasted.clone() });
            self.restore(snapshot, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.read_only {
            return;
        }
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(Snapshot { content: self.content.clone(), selection: self.selection.clone(), pasted: self.pasted.clone() });
            self.restore(snapshot, cx);
        }
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        self.selection = snapshot.selection;
        self.pasted = snapshot.pasted;
        self.reversed = false;
        self.marked = None;
        self.last_edit = EditKind::Other;
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.submits || self.lines.is_none() {
            // A short-lived secret stays with its owner, out of event copies.
            let submitted = if self.without_history { String::new() } else { self.content.clone() };
            cx.emit(TextFieldEvent::Submit(submitted));
        } else {
            self.new_line(&NewLine, window, cx);
        }
    }

    fn new_line(&mut self, _: &NewLine, _: &mut Window, cx: &mut Context<Self>) {
        if self.lines.is_some() {
            self.edit(self.selection.clone(), "\n", EditKind::Other, cx);
        }
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextFieldEvent::Cancel);
    }

    fn show_character_palette(&mut self, _: &ShowCharacterPalette, window: &mut Window, _: &mut Context<Self>) {
        window.show_character_palette();
    }

    // The mouse.

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        if let Some(at) = self.bounds.filter(|_| self.places.is_some()) {
            return self.offset_in_places(position.x - at.origin.x);
        }
        match self.layout.as_ref().filter(|l| l.text == self.content) {
            Some(layout) => layout.offset_for(position - layout.origin),
            None => self.content.len(),
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.reset_blink(cx);
        self.refresh_layout(window);
        if event.modifiers.secondary(cx)
            && let Some(layout) = &self.layout
            && let Some(link) = self.links().iter().find(|link| {
                layout.rects_for(&link.range).iter().any(|bounds| bounds.contains(&(event.position - layout.origin)))
            })
        {
            (link.open.clone())(window, cx);
            cx.stop_propagation();
            return;
        }
        window.focus(&self.focus, cx);
        let offset = self.offset_at(event.position);
        self.goal_x = None;
        self.drag_at = None;
        self.edge_scroll = None;
        self.last_edit = EditKind::Other;
        match event.click_count {
            2 => {
                let word = self.word_around(offset);
                self.selection = word;
                self.reversed = false;
                cx.notify();
            }
            n if n >= 3 => {
                let line = self.line_around(offset);
                self.selection = line;
                self.reversed = false;
                cx.notify();
            }
            _ => {
                self.selecting = true;
                if event.modifiers.shift {
                    self.select_to(offset, cx);
                } else {
                    self.move_to(offset, cx);
                }
            }
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.drag_to(event.position, window, cx);
    }

    /// A held drag's pointer at `position`, anywhere in the window: the selection goes to it; past
    /// the top or bottom of many lines, the field scrolls on while it's held there, faster the
    /// further past (as a Mac's text fields do).
    pub(crate) fn drag_to(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        self.refresh_layout(window);
        self.drag_at = Some(position);
        let offset = self.offset_at(self.aim(position));
        self.select_to(offset, cx);
        if self.lines.is_some() && self.past_edge(position).is_some() && self.edge_scroll.is_none() {
            self.edge_scroll = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(EDGE_TICK).await;
                    let going = this.update_in(cx, |field, window, cx| field.edge_tick(window, cx)).unwrap_or(false);
                    if !going {
                        break;
                    }
                }
            }));
        }
    }

    /// How far a point is past the top (negative) or bottom of the text, if it is.
    fn past_edge(&self, position: Point<Pixels>) -> Option<Pixels> {
        let bounds = self.bounds?;
        if position.y < bounds.top() {
            Some(position.y - bounds.top())
        } else if position.y > bounds.bottom() {
            Some(position.y - bounds.bottom())
        } else {
            None
        }
    }

    /// Where a drag at `position` selects to: there, or, past the top or bottom, a step past that
    /// edge (longer the further the pointer is), which the caret's reveal scrolls into view.
    fn aim(&self, position: Point<Pixels>) -> Point<Pixels> {
        match (self.bounds, self.past_edge(position)) {
            (Some(bounds), Some(past)) => {
                let step = (past.abs() / 4.).clamp(px(1.), self.kind.size.line_height() * 2.);
                point(position.x, if past < px(0.) { bounds.top() - step } else { bounds.bottom() + step })
            }
            _ => position,
        }
    }

    /// One step of scrolling while a drag is held past an edge: false once it isn't.
    fn edge_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.drag_at.filter(|at| self.selecting && self.past_edge(*at).is_some()) {
            Some(at) => {
                self.refresh_layout(window);
                let offset = self.offset_at(self.aim(at));
                self.select_to(offset, cx);
                true
            }
            None => {
                self.edge_scroll = None;
                false
            }
        }
    }

    fn end_drag(&mut self) {
        self.selecting = false;
        self.drag_at = None;
        self.edge_scroll = None;
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(self.kind.size.line_height());
        if self.lines.is_some() || self.markdown.is_some() {
            let (Some(layout), Some(bounds)) = (&self.layout, self.bounds) else { return };
            let max = (layout.content_height - bounds.size.height).max(px(0.));
            let next = (self.scroll - delta.y).clamp(px(0.), max);
            if next == self.scroll {
                return;
            }
            self.scroll = next;
            // The enclosing list handles the wheel only once the field can't move.
            cx.stop_propagation();
        } else {
            self.scroll -= delta.x;
        }
        cx.notify();
    }

    // UTF-16, which input methods speak.

    fn offset_from_utf16(&self, utf16: usize) -> usize {
        let mut utf8 = 0;
        let mut count = 0;
        for ch in self.content.chars() {
            if count >= utf16 {
                break;
            }
            count += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, utf8: usize) -> usize {
        self.content[..utf8.min(self.content.len())].encode_utf16().count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        // A key isn't handed to input methods or the system's text services, only its dots.
        if self.masked {
            return Some(layout::dots(&self.content[range]));
        }
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selection), reversed: self.reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        let kind = if self.marked.is_some() { EditKind::Commit } else { EditKind::Typing };
        self.edit(range, text, kind, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        selected_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled || self.read_only {
            return;
        }
        let range = range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        let mut normalized = self.normalize(text);
        let text = normalized.as_str();
        // Composition is one undo step: keep the state from before it started.
        if self.marked.is_none() {
            self.push_undo();
            self.redo.clear();
        }
        self.replace_content(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let start_utf16 = self.offset_to_utf16(range.start);
        let len_utf16 = text.encode_utf16().count();
        self.selection = selected_utf16
            .map(|s| {
                self.range_from_utf16(&(start_utf16 + s.start.min(len_utf16)..start_utf16 + s.end.min(len_utf16)))
            })
            .unwrap_or(range.start + text.len()..range.start + text.len());
        if self.without_history {
            normalized.zeroize();
        }
        self.reversed = false;
        self.last_edit = EditKind::Other;
        self.reset_blink(cx);
        self.reveal_caret = true;
        cx.emit(TextFieldEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.refresh_layout(window);
        let range = self.range_from_utf16(&range_utf16);
        let layout = self.layout.as_ref().filter(|l| l.text == self.content)?;
        let start = layout.position_for(range.start);
        let end = layout.position_for(range.end);
        let width = if end.y == start.y && end.x > start.x { end.x - start.x } else { px(1.) };
        Some(Bounds::new(layout.origin + start, gpui::size(width, layout.height_at(start.y))))
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, window: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.refresh_layout(window);
        let layout = self.layout.as_ref().filter(|l| l.text == self.content)?;
        Some(self.offset_to_utf16(layout.offset_for(point - layout.origin)))
    }
}

impl TextField {
    /// `field` as a screen reader is told of it: what it's for, and what's in it unless that's secret.
    fn spoken(&self, field: gpui::Div, window: &Window, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        use gpui::StatefulInteractiveElement as _;
        let role = match self.lines {
            _ if self.secret => gpui::Role::PasswordInput,
            Some(_) => gpui::Role::MultilineTextInput,
            None => gpui::Role::TextInput,
        };
        field
            .id(("text-field", cx.entity_id()))
            .role(role)
            .aria_label(self.placeholder.clone())
            .when(window.is_a11y_active() && !self.secret, |field| field.aria_value(self.content.clone()))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.blink_subscriptions.is_empty() {
            let focus = self.focus.clone();
            self.blink_subscriptions = vec![
                cx.on_focus(&focus, window, |this, window, cx| this.sync_blink(window, cx)),
                cx.on_blur(&focus, window, |this, window, cx| this.sync_blink(window, cx)),
                cx.observe_window_activation(window, |this, window, cx| this.sync_blink(window, cx)),
            ];
        }
        self.sync_blink(window, cx);
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let focused = self.focus.is_focused(window);
        let mut field = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, _, _, cx| {
                this.reset_blink(cx);
                cx.notify();
            }))
            .cursor_text()
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_line_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::line_start))
            .on_action(cx.listener(Self::line_end))
            .on_action(cx.listener(Self::select_line_start))
            .on_action(cx.listener(Self::select_line_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::new_line))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::show_character_palette))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.end_drag()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.end_drag()))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll_wheel))
            .w_full()
            .text_ui(self.kind.size)
            .text_color(c.text);
        if let Some(weight) = self.kind.weight {
            field = field.font_weight(weight);
        }

        let mut field = match (self.markdown.as_ref().filter(|_| !self.masked), self.places) {
            (Some(editor), _) => self.markdown_field(field, editor, cx),
            // (Its own text takes what's typed under the places, unseen.)
            (None, Some(groups)) => field
                .relative()
                .child(div().absolute().left_0().bottom_0().w_full().overflow_hidden().opacity(0.).child(TextElement { field: cx.entity() }))
                .child(self.drawn_in_places(groups, focused, c)),
            (None, None) => field.child(TextElement { field: cx.entity() }),
        };
        if self.inline {
            let hover = c.hover;
            let changes = !self.disabled && !self.read_only;
            // (The wash reaches out past the words, which stay in line with what's around them.)
            field = field
                .rounded(crate::theme::radius::SMALL)
                .px(space::S1)
                .when(changes && !focused, |d| d.hover(move |s| s.bg(hover)));
            field = div().w_full().child(self.spoken(field.w_auto().mx(-space::S1), window, cx));
        }
        if !self.bare {
            let state = crate::input::FrameState { focused, error: self.error.is_some(), disabled: self.disabled, read_only: self.read_only };
            field = crate::input::frame(field, state, self.lines.is_some(), cx);
        }
        if self.disabled {
            field = field.cursor_default();
        }
        let field = if self.inline { field.into_any_element() } else { self.spoken(field, window, cx).into_any_element() };
        match self.error.clone().filter(|_| !self.in_frame) {
            None => field,
            Some(error) => div()
                .flex()
                .flex_col()
                .w_full()
                .gap(space::S1)
                .child(field)
                .child(crate::notice::Notice::said("field-error", crate::notice::Tone::Error, error))
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod blink_tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn focus_and_activation_cancel_timer(cx: &mut TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let (field, cx) = cx.add_window_view(|_, cx| TextField::new(cx));
        cx.update(|window, _| window.activate_window());
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.blink_task.is_some()));
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.blink_task.is_none()));
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.blink_task.is_some()));
        cx.deactivate_window();
        assert!(field.read_with(cx, |field, _| field.blink_task.is_none()));
    }

    #[gpui::test]
    fn timer_toggles_and_input_restarts_solid_period(cx: &mut TestAppContext) {
        let field = cx.new(TextField::new);
        field.update(cx, |field, cx| {
            field.blink_enabled = true;
            field.reset_blink(cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        assert!(!field.read_with(cx, |field, _| field.caret_visible));
        field.update(cx, |field, cx| field.set_text("a", cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(499));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.caret_visible));
        field.update(cx, |field, cx| field.move_to(0, cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        assert!(!field.read_with(cx, |field, _| field.caret_visible));
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.caret_visible));
        field.update(cx, |field, cx| {
            field.blink_enabled = false;
            field.reset_blink(cx);
            assert!(field.blink_task.is_none());
        });
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(field.read_with(cx, |field, _| field.caret_visible));
    }
}

#[cfg(test)]
mod pasted_tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_long_paste_stays_marked_as_its_text_and_the_words_around_it_change(cx: &mut TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let (field, cx) = cx.add_window_view(|_, cx| TextField::new(cx).multi_line(1, 6).marks_pastes(|text| text.lines().count() > 3));
        let log = "one\ntwo\nthree\nfour\nfive";
        field.update(cx, |field, cx| {
            field.set_text("Look: ", cx);
            field.paste_text(log, cx);
            assert_eq!(field.pasted(), [6..6 + log.len()]);
            // A short paste is words.
            field.paste_text(" ok", cx);
            assert_eq!(field.pasted(), [6..6 + log.len()]);
            // Written inside it, it's longer; before it, it moves; just after it, it isn't it.
            field.select_range(9..9, cx);
            field.replace_selection("--", cx);
            assert_eq!(field.pasted(), [6..8 + log.len()]);
            field.select_range(0..0, cx);
            field.replace_selection("Hi. ", cx);
            assert_eq!(field.pasted(), [10..12 + log.len()]);
            let end = 12 + log.len();
            field.select_range(end..end, cx);
            field.replace_selection("!", cx);
            assert_eq!(field.pasted(), [10..end]);
            assert_eq!(&field.text()[10..end], "one--\ntwo\nthree\nfour\nfive");
        });
        // Undone, it's where it was.
        cx.update(|window, cx| field.update(cx, |field, cx| field.undo(&Undo, window, cx)));
        field.update(cx, |field, cx| {
            assert_eq!(field.pasted(), [10..12 + log.len()]);
            // Taken whole, it's gone; cleared, so is every mark.
            field.select_range(8..14 + log.len(), cx);
            field.replace_selection("", cx);
            assert!(field.pasted().is_empty());
            field.paste_text(log, cx);
            assert_eq!(field.pasted().len(), 1);
            field.set_text("", cx);
            assert!(field.pasted().is_empty());
        });
    }

    #[gpui::test]
    fn marks_set_are_kept_only_where_they_fit_the_text(cx: &mut TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let (field, cx) = cx.add_window_view(|_, cx| TextField::new(cx).multi_line(1, 6));
        field.update(cx, |field, cx| {
            field.set_text("ab é cd ef", cx);
            // In order and inside it: kept. Overlapping the one before, empty, past its end, or
            // inside a character: left out.
            field.set_pasted([0..2, 1..3, 3..5, 5..5, 4..5, 9..12, 7..30]);
            assert_eq!(field.pasted(), [0..2, 3..5]);
            field.set_pasted([4..5]);
            assert!(field.pasted().is_empty(), "inside é");
        });
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    #[gpui::test]
    fn multiline_scroll_reaches_the_page_only_at_an_edge(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, ScrollDelta, ScrollHandle, StatefulInteractiveElement};
        struct Page(gpui::Entity<TextField>, ScrollHandle);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("page").w(px(320.)).h(px(140.)).overflow_y_scroll().track_scroll(&self.1)
                    .child(self.0.clone()).child(div().h(px(500.)))
            }
        }
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let page = ScrollHandle::new();
        let field = cx.new(|cx| TextField::new(cx).multi_line(2, 4));
        field.update(cx, |field, cx| field.set_text_at_start("line\n".repeat(30), cx));
        let (_, cx) = cx.add_window_view(|_, _| Page(field.clone(), page.clone()));
        cx.run_until_parked();
        let position = field.read_with(cx, |field, _| field.bounds.unwrap().center());
        cx.simulate_mouse_move(position, None, Modifiers::default());
        let mut wheel = |y| {
            cx.run_until_parked();
            cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(point(px(0.), px(y))), ..Default::default() });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            field.read_with(cx, |field, _| field.scroll)
        };
        assert!(wheel(-20.) > px(0.));
        assert_eq!(page.offset().y, px(0.));
        let bottom = wheel(-2000.);
        assert_eq!(page.offset().y, px(0.));
        assert_eq!(wheel(-10.), bottom);
        assert!(page.offset().y < px(0.));
        assert_eq!(wheel(2000.), px(0.));
        assert!(page.offset().y < px(0.));
        wheel(20.);
        assert_eq!(page.offset().y, px(0.));
    }

    /// The user's (11-17): a long description opened scrolled to its end, and a selection dragged
    /// past its bottom didn't scroll it. Opened to be read, it's at its top, the caret there; a drag
    /// held past its bottom scrolls on, the selection going with it, until it's let go.
    #[gpui::test]
    fn a_long_text_opens_at_its_top_and_a_drag_held_past_its_bottom_scrolls_it(cx: &mut TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let (field, cx) = cx.add_window_view(|_, cx| TextField::new(cx).multi_line(2, 4));
        let text: String = (1..=30).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
        field.update(cx, |field, cx| field.set_text_at_start(text.clone(), cx));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        draw(cx);
        assert_eq!(field.read_with(cx, |field, _| (field.scroll, field.selection.clone())), (px(0.), 0..0), "at its top, the caret there");

        let bounds = field.read_with(cx, |field, _| field.bounds.expect("laid out"));
        let start = point(bounds.left() + px(1.), bounds.top() + px(4.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        draw(cx);
        let below = point(bounds.left() + px(20.), bounds.bottom() + px(60.));
        cx.simulate_mouse_move(below, Some(MouseButton::Left), Modifiers::default());
        for _ in 0..30 {
            cx.executor().advance_clock(EDGE_TICK);
            draw(cx);
        }
        let (scroll, selection) = field.read_with(cx, |field, _| (field.scroll, field.selection.clone()));
        assert!(scroll > px(0.), "it scrolled on while the drag was held below it");
        assert_eq!(selection.start, 0, "from where the drag began");
        assert!(selection.end > text.find("Line 8").unwrap(), "past the lines it showed at first: {selection:?}");

        // Let go: it stops.
        cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::default());
        draw(cx);
        let held = field.read_with(cx, |field, _| (field.scroll, field.selection.clone()));
        cx.executor().advance_clock(EDGE_TICK * 10);
        draw(cx);
        assert_eq!(field.read_with(cx, |field, _| (field.scroll, field.selection.clone())), held);
    }
}
