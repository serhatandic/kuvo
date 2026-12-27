//! The text field's element: shapes and wraps the text, sizes the field to its lines (between
//! a minimum and a maximum, scrolling past it), and paints selection, text and caret.
//!
//! The single-line shaping, the underlined run for marked text and the input-handler
//! registration are adapted from GPUI's `examples/input.rs` (Copyright 2022 - 2025 Zed
//! Industries, Inc., Apache-2.0; the license text is in `Licenses/gpui.txt` at the repository's
//! root), and modified: wrapping, many lines, scrolling and our look are ours.

use std::ops::Range;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, ParentElement, Pixels, Point, SharedString, Size, Style,
    TextAlign, TextRun, UnderlineStyle, Window, WrappedLine, div, fill, point, px, relative, size,
};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{InlineBlock, TextField};
use crate::theme::{ActiveTheme, MONO_FONT, TextRole, TypeSize, UI_FONT};

/// The type a field's text is set in: its size (the body's unless told otherwise) and, where it
/// has one of its own, its weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FieldType {
    pub size: TypeSize,
    pub weight: Option<gpui::FontWeight>,
    /// Set in the monospaced face (a key, a code).
    pub mono: bool,
    pub ink: Option<super::markdown::Ink>,
}

impl Default for FieldType {
    fn default() -> Self {
        FieldType { size: TypeSize::Body, weight: None, mono: false, ink: None }
    }
}

/// The shaped text of a field, kept from the last paint so clicks, IME and arrow keys can map
/// between positions and offsets.
pub(super) struct Layout {
    /// The text this was shaped from; a stale layout is never used.
    pub text: String,
    /// One wrapped line per paragraph (the text split at newlines).
    pub lines: SmallVec<[WrappedLine; 1]>,
    blocks: Vec<(usize, Range<usize>, Pixels)>,
    /// The byte offset each paragraph starts at.
    pub starts: Vec<usize>,
    /// The top of each paragraph, from the top of the text.
    pub tops: Vec<Pixels>,
    pub line_height: Pixels,
    /// The type it was shaped in.
    pub kind: FieldType,
    /// The width the text wraps at (`None` for one line).
    pub wrap: Option<Pixels>,
    /// Where the text's top-left is drawn, in window coordinates (scroll included).
    pub origin: Point<Pixels>,
    pub content_height: Pixels,
    /// Drawn as dots (a key): the lines are the dots', and offsets are mapped to and from the text.
    pub masked: bool,
}

/// What a masked field shows for each character.
const DOT: char = '•';

/// What a masked field draws for `text`: a dot a character.
pub(super) fn dots(text: &str) -> String {
    std::iter::repeat_n(DOT, text.chars().count()).collect()
}

fn row_height(line: &WrappedLine, body: Pixels) -> Pixels {
    let size = line.unwrapped_layout.font_size;
    if size == TypeSize::Title.size() {
        TypeSize::Title.line_height()
    } else if size > TypeSize::Body.size() {
        // (A heading in Markdown.)
        body.max(TextRole::ReadingTitle.line_height())
    } else {
        body
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        if self.masked {
            zeroize::Zeroize::zeroize(&mut self.text);
        }
    }
}

impl Layout {
    pub fn height_at(&self, y: Pixels) -> Pixels {
        let ix = self.tops.partition_point(|top| *top <= y).saturating_sub(1);
        self.lines.get(ix).map_or(self.line_height, |line| row_height(line, self.line_height))
    }

    /// Shapes new text where the old was drawn, for questions asked about text that changed
    /// since the last paint (an input method placing its window, an arrow key pressed twice
    /// within a frame). The next paint replaces it.
    /// `text` is the field's; `shown`, what's drawn for it (its atoms' words in their places, as
    /// many bytes).
    pub fn reshape(&mut self, text: &str, shown: &str, marked: Option<&Range<usize>>, window: &Window) {
        self.blocks.clear();
        if text.is_empty() {
            self.lines = SmallVec::new();
            self.starts = vec![0];
            self.tops = vec![px(0.)];
            self.content_height = self.line_height;
        } else {
            let shown = if self.masked { dots(text) } else { shown.to_owned() };
            let (lines, starts, tops, height) = shape(&shown, if self.masked { None } else { marked }, gpui::black(), self.wrap, self.kind, window);
            self.lines = lines;
            self.starts = starts;
            self.tops = tops;
            self.content_height = height;
        }
        if self.masked {
            zeroize::Zeroize::zeroize(&mut self.text);
        }
        self.text = text.to_string();
    }

    /// Where a text offset is in what's drawn (the same but for a masked field).
    fn shown(&self, offset: usize) -> usize {
        if self.masked { self.text[..offset.min(self.text.len())].chars().count() * DOT.len_utf8() } else { offset }
    }

    /// The text offset of an offset in what's drawn.
    fn unshown(&self, offset: usize) -> usize {
        if self.masked { self.text.char_indices().nth(offset / DOT.len_utf8()).map_or(self.text.len(), |(ix, _)| ix) } else { offset }
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|start| *start <= offset).saturating_sub(1)
    }

    /// The offsets the visual rows of a paragraph start at, local to the paragraph.
    pub fn row_starts(line: &WrappedLine) -> SmallVec<[usize; 4]> {
        let mut starts = SmallVec::new();
        starts.push(0);
        for boundary in line.wrap_boundaries.iter() {
            let run = &line.unwrapped_layout.runs[boundary.run_ix];
            starts.push(run.glyphs[boundary.glyph_ix].index);
        }
        starts
    }

    /// The caret position for an offset, relative to the text's top-left.
    pub fn position_for(&self, offset: usize) -> Point<Pixels> {
        // An empty field (showing its placeholder) has no lines: the caret is at the start.
        if self.lines.is_empty() {
            return Point::default();
        }
        let offset = self.shown(offset);
        let ix = self.line_of(offset);
        if let Some((_, range, height)) = self.blocks.iter().find(|(row, _, _)| *row == ix) {
            return point(px(0.), self.tops[ix] + if offset >= range.end { *height - self.line_height } else { px(0.) });
        }
        let local = offset.saturating_sub(self.starts[ix]).min(self.lines[ix].len());
        let at = self.lines[ix].position_for_index(local, row_height(&self.lines[ix], self.line_height)).unwrap_or_default();
        point(at.x, at.y + self.tops[ix])
    }

    /// The offset nearest a point relative to the text's top-left.
    pub fn offset_for(&self, at: Point<Pixels>) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        if at.y < px(0.) {
            return 0;
        }
        if at.y >= self.content_height {
            return self.text.len();
        }
        let shown = self.offset_shown(at);
        self.unshown(shown)
    }

    fn offset_shown(&self, at: Point<Pixels>) -> usize {
        let ix = self.tops.partition_point(|top| *top <= at.y).saturating_sub(1);
        if let Some((_, range, height)) = self.blocks.iter().find(|(row, _, _)| *row == ix) {
            return if at.y - self.tops[ix] < *height / 2. { range.start } else { range.end };
        }
        let line = &self.lines[ix];
        let rows = line.wrap_boundaries.len() + 1;
        let height = row_height(line, self.line_height);
        let local_y = (at.y - self.tops[ix]).min(height * rows as f32 - px(0.5));
        let local = match line.closest_index_for_position(point(at.x.max(px(0.)), local_y), height) {
            Ok(i) | Err(i) => i,
        };
        self.starts[ix] + local.min(line.len())
    }

    pub fn vertical_y(&self, y: Pixels, rows: f32) -> Pixels {
        // Aim just inside the adjacent row, even across a change in heading size.
        let mut target = if rows > 0. { y + self.height_at(y) + self.line_height / 2. } else { y - self.line_height / 2. };
        for (row, _, height) in &self.blocks {
            let top = self.tops[*row];
            if rows > 0. && target >= top && target < top + *height {
                target = top + *height + self.line_height / 2.;
            } else if rows < 0. && target >= top && target < top + *height {
                target = top - self.line_height / 2.;
            }
        }
        target
    }

    /// Rectangles covering a range, one per visual row, relative to the text's top-left.
    pub fn rects_for(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut rects = Vec::new();
        if range.is_empty() {
            return rects;
        }
        let range = &(self.shown(range.start)..self.shown(range.end));
        let newline_width = px(6.);
        for (ix, line) in self.lines.iter().enumerate() {
            if self.blocks.iter().any(|(row, _, _)| *row == ix) {
                continue;
            }
            let start = self.starts[ix];
            let end = start + line.len();
            if range.end < start || range.start > end {
                continue;
            }
            let row_starts = Self::row_starts(line);
            let layout = &line.unwrapped_layout;
            for (row, row_start) in row_starts.iter().enumerate() {
                let row_end = row_starts.get(row + 1).copied().unwrap_or(line.len());
                let (abs_start, abs_end) = (start + row_start, start + row_end);
                let from = range.start.max(abs_start);
                let to = range.end.min(abs_end);
                let last_row = row + 1 == row_starts.len();
                // A selection running past the end of the paragraph covers its newline too.
                let covers_newline = last_row && range.end > end;
                if from > to || (from == to && !covers_newline) {
                    continue;
                }
                let row_x = layout.x_for_index(*row_start);
                let x0 = layout.x_for_index(from - start) - row_x;
                let mut x1 = layout.x_for_index(to - start) - row_x;
                if covers_newline {
                    x1 += newline_width;
                }
                let height = row_height(line, self.line_height);
                let y = self.tops[ix] + height * row as f32;
                rects.push(Bounds::new(point(x0, y), size(x1 - x0, height)));
            }
        }
        rects
    }
}

/// Shapes a field's text at a width.
pub(super) fn shape(
    text: &str,
    marked: Option<&Range<usize>>,
    color: Hsla,
    width: Option<Pixels>,
    kind: FieldType,
    window: &Window,
) -> (SmallVec<[WrappedLine; 1]>, Vec<usize>, Vec<Pixels>, Pixels) {
    shape_runs(text, marked, color, width, kind, window, &[], color)
}

/// Where a chip's pill is in the text: its words, after the gap it begins with and before one it
/// ends with (a name of any length keeps its bytes: " crash.log " for "[crash.log]").
fn pill_of(atom: &super::Atom) -> Range<usize> {
    let end = if atom.shown.ends_with(' ') && atom.range.end > atom.range.start + 1 { atom.range.end - 1 } else { atom.range.end };
    atom.range.start + 1..end
}

/// A run of a field's text set apart: a link (underlined), or a chip's words.
#[derive(Clone, Copy, PartialEq)]
enum Apart {
    Link,
    Chip,
}

/// A field's runs of `len` bytes: the links underlined and the chips' words in the accent
/// (`apart`), and what an input method is still composing (`marked`) underlined in the text's
/// colour, beside links and chips too (#5230: it was lost wherever there were any).
fn runs_of(len: usize, marked: Option<&Range<usize>>, color: Hsla, apart: &[(Range<usize>, Apart)], accent: Hsla, run: TextRun) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut at = 0;
    for (range, how) in apart {
        if range.start < at || range.end > len { continue; }
        if at < range.start { runs.push(TextRun { len: range.start - at, ..run.clone() }); }
        runs.push(match how {
            Apart::Link => TextRun {
                len: range.len(), color: accent,
                underline: Some(UnderlineStyle { color: Some(accent), thickness: px(1.), wavy: false }),
                ..run.clone()
            },
            Apart::Chip => TextRun { len: range.len(), color: accent, ..run.clone() },
        });
        at = range.end;
    }
    if at < len { runs.push(TextRun { len: len - at, ..run.clone() }); }
    let Some(marked) = marked.filter(|marked| !marked.is_empty() && marked.end <= len) else {
        return runs.into_iter().filter(|r| r.len > 0).collect();
    };
    // Each run cut where the composing starts and ends; the part inside it underlined.
    let underline = UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false };
    let mut cut = Vec::with_capacity(runs.len() + 2);
    let mut start = 0;
    for each in runs {
        let end = start + each.len;
        let mut from = start;
        for edge in [marked.start, marked.end] {
            if edge > from && edge < end {
                cut.push((from..edge, each.clone()));
                from = edge;
            }
        }
        cut.push((from..end, each));
        start = end;
    }
    cut.into_iter()
        .filter(|(range, _)| !range.is_empty())
        .map(|(range, each)| {
            let inside = range.start >= marked.start && range.end <= marked.end;
            TextRun { len: range.len(), underline: if inside { Some(underline) } else { each.underline }, ..each }
        })
        .collect()
}

fn shape_runs(
    text: &str, marked: Option<&Range<usize>>, color: Hsla, width: Option<Pixels>,
    kind: FieldType, window: &Window, apart: &[(Range<usize>, Apart)], accent: Hsla,
) -> (SmallVec<[WrappedLine; 1]>, Vec<usize>, Vec<Pixels>, Pixels) {
    let style = window.text_style();
    let mut font = gpui::Font { family: if kind.mono { MONO_FONT } else { UI_FONT }.into(), ..style.font() };
    if let Some(weight) = kind.weight {
        font.weight = weight;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = runs_of(text.len(), marked, color, apart, accent, run);
    let line_height = kind.size.line_height();
    let shape = |text: &str, size: Pixels, runs: &[TextRun]| {
        window.text_system().shape_text(SharedString::from(text.to_string()), size, runs, width, None).unwrap_or_default()
    };
    let lines = if let Some(ink) = kind.ink {
        let mut lines = SmallVec::<[WrappedLine; 1]>::new();
        super::markdown::paragraphs(text, runs, ink, kind.size, |line, size, runs| lines.extend(shape(line, size, runs)));
        lines
    } else {
        shape(text, kind.size.size(), &runs)
    };
    let mut starts = Vec::with_capacity(lines.len());
    let mut tops = Vec::with_capacity(lines.len());
    let (mut offset, mut top) = (0, px(0.));
    for line in &lines {
        starts.push(offset);
        tops.push(top);
        offset += line.len() + 1;
        top += row_height(line, line_height) * (line.wrap_boundaries.len() + 1) as f32;
    }
    (lines, starts, tops, top)
}

type Shaped = (SmallVec<[WrappedLine; 1]>, Vec<usize>, Vec<Pixels>, Pixels);
type BlockRows = Vec<(usize, Range<usize>, Pixels)>;

/// The conversation leaves room for one extra row above the empty field.
const OFFER_ROWS: usize = 2;

/// Only the preview is shortened. Use the field's own line breaks, including ones
/// the writer put there, and make room for the ellipsis in the same font.
fn shape_offer(text: &str, color: Hsla, width: Option<Pixels>, kind: FieldType, window: &Window) -> Shaped {
    let lay_out = |words: &str| shape(words, None, color, width, kind, window);
    let full = lay_out(text);
    let (lines, starts, _, _) = &full;
    let overflow = lines.iter().zip(starts).flat_map(|(line, &start)| {
        Layout::row_starts(line).into_iter().map(move |offset| start + offset)
    }).nth(OFFER_ROWS);
    let Some(end) = overflow else { return full };
    let before = &text[..end];
    let mut prefix = before.strip_suffix('\n').unwrap_or(before);
    loop {
        prefix = prefix.trim_end_matches([' ', '\t', '\r']);
        let preview = lay_out(&format!("{prefix}…"));
        if preview.3 <= kind.size.line_height() * OFFER_ROWS as f32 {
            return preview;
        }
        let Some((last, _)) = prefix.grapheme_indices(true).next_back() else { return preview };
        prefix = &prefix[..last];
    }
}

fn shape_editor(
    text: &str, marked: Option<&Range<usize>>, color: Hsla, width: Option<Pixels>,
    kind: FieldType, window: &Window, blocks: &[InlineBlock], links: &[(Range<usize>, Apart)], accent: Hsla,
) -> (Shaped, BlockRows) {
    if blocks.is_empty() {
        return (shape_runs(text, marked, color, width, kind, window, links, accent), Vec::new());
    }
    let mut lines = SmallVec::new();
    let mut starts = Vec::new();
    let mut tops = Vec::new();
    let mut rows = Vec::new();
    let mut top = px(0.);
    let mut at = 0;
    for (end, block) in blocks.iter().map(|block| (block.range.start, Some(block))).chain([(text.len(), None)]) {
        let mut piece = &text[at..end];
        let after_block = at != 0;
        if after_block && piece.starts_with('\n') {
            at += 1;
            piece = &piece[1..];
        }
        if block.is_some() {
            piece = piece.strip_suffix('\n').unwrap_or(piece);
        }
        if !piece.is_empty() || block.is_none() {
            let local_links: Vec<_> = links.iter().filter(|(link, _)| link.start >= at && link.end <= at + piece.len())
                .map(|(link, how)| (link.start - at..link.end - at, *how)).collect();
            let local_mark = marked.filter(|mark| mark.start >= at && mark.end <= at + piece.len())
                .map(|mark| mark.start - at..mark.end - at);
            let (part, offsets, heights, height) = shape_runs(piece, local_mark.as_ref(), color, width, kind, window, &local_links, accent);
            lines.extend(part);
            starts.extend(offsets.into_iter().map(|offset| at + offset));
            tops.extend(heights.into_iter().map(|height| top + height));
            top += height;
        }
        if let Some(block) = block {
            let (blank, _, _, _) = shape(" ", None, color, None, kind, window);
            let height = (block.height)(width.unwrap_or_default());
            rows.push((lines.len(), block.range.clone(), height));
            lines.extend(blank);
            starts.push(block.range.start);
            tops.push(top);
            top += height;
            at = block.range.end;
        }
    }
    ((lines, starts, tops, top), rows)
}

/// The element that draws a [`TextField`]'s text.
pub(super) struct TextElement {
    pub field: Entity<TextField>,
}

pub(super) struct Prepainted {
    selection: Vec<Bounds<Pixels>>,
    caret: Option<Bounds<Pixels>>,
    origin: Point<Pixels>,
    /// The placeholder, when the field is empty: it isn't part of the field's layout.
    placeholder: Option<SmallVec<[WrappedLine; 1]>>,
    line_height: Pixels,
    tops: Vec<Pixels>,
    blocks: Vec<(usize, AnyElement)>,
    /// The chips' pills, drawn under their words.
    chips: Vec<Bounds<Pixels>>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let field = self.field.read(cx);
        let kind = field.display_kind(cx);
        let line_height = kind.size.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let Some((min_lines, max_lines)) = field.lines else {
            style.size.height = line_height.into();
            return (window.request_layout(style, [], cx), ());
        };
        let offer = field.offered();
        let max_lines = if offer.is_some() { max_lines.min(OFFER_ROWS) } else { max_lines };
        let text = offer.map_or_else(|| field.content.clone(), ToString::to_string);
        let block_sizes = field.blocks().iter().map(|block| (block.range.clone(), block.height.clone())).collect::<Vec<_>>();
        let height_limit = field.height_limit();
        let layout_id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let mut height = px(0.);
            let mut at = 0;
            for (range, block_height) in &block_sizes {
                let piece = &text[at..range.start];
                if !piece.is_empty() {
                    height += shape(piece.trim_matches('\n'), None, gpui::black(), width, kind, window).3;
                }
                height += block_height(width.unwrap_or_default());
                at = range.end;
            }
            let last = &text[at..];
            height += shape(if at == 0 { last } else { last.strip_prefix('\n').unwrap_or(last) }, None, gpui::black(), width, kind, window).3.max(line_height);
            let min = line_height * min_lines as f32;
            let height = match height_limit {
                Some((limit, true)) => limit.max(line_height),
                Some((limit, false)) => height.max(min).min(limit.max(line_height)),
                None => height.max(min).min(line_height * max_lines as f32),
            };
            Size { width: width.unwrap_or_default(), height }
        });
        self.field.update(cx, |field, _| field.laid = Some(layout_id));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let colors = cx.theme().colors.clone();
        let focused = self.field.read(cx).focus.is_focused(window);
        let kind = self.field.read(cx).display_kind(cx);
        let (mut painted, overlays) = self.field.update(cx, |field, _cx| {
            let multi = field.lines.is_some();
            let showing_placeholder = field.content.is_empty() && field.marked.is_none();
            let atoms = if showing_placeholder { Vec::new() } else { field.atoms() };
            let (text, color) = if showing_placeholder {
                (field.offered().unwrap_or(&field.placeholder).to_string(), colors.text_faint)
            } else {
                (if field.masked { dots(&field.content) } else { field.shown_text(&atoms) }, if field.disabled { colors.text_faint } else if field.inline && field.error.is_some() { colors.danger } else { colors.text })
            };
            let wrap = multi.then_some(bounds.size.width);
            // (A chip's words after its gap, in the accent, on its pill.)
            let mut links: Vec<_> = field.links().iter().map(|link| (link.range.clone(), Apart::Link)).chain(atoms.iter().map(|atom| (pill_of(atom), Apart::Chip))).collect();
            links.sort_by_key(|(range, _)| range.start);
            let ((lines, starts, tops, content_height), block_rows) = if field.offered().is_some() {
                (shape_offer(&text, color, wrap, kind, window), Vec::new())
            } else {
                shape_editor(&text, if field.masked { None } else { field.marked.as_ref() }, color, wrap, kind, window, field.blocks(), &links, colors.accent_text)
            };
            let line_height = field.kind.size.line_height();

            // Keep the caret in view: vertically for many lines, sideways for one.
            let first_width = lines.first().map(|l| l.width()).unwrap_or_default();
            let (lines, placeholder) = if showing_placeholder { (SmallVec::new(), Some(lines)) } else { (lines, None) };
            let mut layout = Layout {
                text: field.content.clone(),
                lines,
                blocks: block_rows,
                starts: if showing_placeholder { vec![0] } else { starts },
                tops: if showing_placeholder { vec![px(0.)] } else { tops },
                line_height,
                kind,
                wrap,
                origin: bounds.origin,
                // An offer takes up to two rows. A placeholder takes one.
                content_height: if showing_placeholder && field.offered().is_none() { line_height } else { content_height },
                masked: field.masked,
            };
            let caret_at = if showing_placeholder {
                point(px(0.), px(0.))
            } else {
                layout.position_for(field.cursor())
            };
            let caret_height = layout.height_at(caret_at.y);
            if multi {
                let max_scroll = (layout.content_height - bounds.size.height).max(px(0.));
                if field.reveal_caret {
                    if caret_at.y < field.scroll {
                        field.scroll = caret_at.y;
                    } else if caret_at.y + caret_height > field.scroll + bounds.size.height {
                        field.scroll = caret_at.y + caret_height - bounds.size.height;
                    }
                }
                field.scroll = field.scroll.clamp(px(0.), max_scroll);
                layout.origin = point(bounds.origin.x, bounds.origin.y - field.scroll);
            } else {
                let max_scroll = (first_width + px(2.) - bounds.size.width).max(px(0.));
                if field.reveal_caret {
                    if caret_at.x < field.scroll {
                        field.scroll = caret_at.x;
                    } else if caret_at.x + px(2.) > field.scroll + bounds.size.width {
                        field.scroll = caret_at.x + px(2.) - bounds.size.width;
                    }
                }
                // (A name nobody's typing in reads from its start.)
                if field.centered && !focused {
                    field.scroll = px(0.);
                }
                field.scroll = field.scroll.clamp(px(0.), max_scroll);
                let before = if field.centered { ((bounds.size.width - first_width) / 2.).max(px(0.)) } else { px(0.) };
                layout.origin = point(bounds.origin.x + before - field.scroll, bounds.origin.y);
            }
            field.reveal_caret = false;
            field.bounds = Some(bounds);

            let origin = layout.origin;
            let selection = if showing_placeholder {
                Vec::new()
            } else {
                layout
                    .rects_for(&field.selection)
                    .into_iter()
                    .map(|r| Bounds::new(r.origin + origin, r.size))
                    .collect()
            };
            let caret = (focused && window.is_window_active() && field.caret_visible && field.selection.is_empty() && !field.disabled).then(|| {
                Bounds::new(
                    point(origin.x + caret_at.x - px(0.5), origin.y + caret_at.y + px(1.)),
                    size(px(2.), caret_height - px(2.)),
                )
            });
            let overlays = layout.blocks.iter().zip(field.blocks()).filter_map(|((row, _, height), block)| {
                let top = origin.y + layout.tops[*row];
                (top < bounds.bottom() && top + *height > bounds.top()).then(|| (*row, top, *height, block.draw.clone()))
            }).collect::<Vec<_>>();
            let tops = layout.tops.clone();
            let chips = atoms.iter().flat_map(|atom| layout.rects_for(&pill_of(atom))).map(|rect| {
                super::name_pill::around(Bounds::new(point(origin.x + rect.origin.x, origin.y + rect.origin.y), rect.size))
            }).collect();
            field.layout = Some(layout);
            (Prepainted { selection, caret, origin, placeholder, line_height, tops, blocks: Vec::new(), chips }, overlays)
        });
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for (row, top, height, draw) in overlays {
                let mut block = div()
                    .id(("field-inline-block", row))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(draw(bounds.size.width, cx))
                    .into_any_element();
                block.prepaint_as_root(point(painted.origin.x, top), size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::Definite(height)), window, cx);
                painted.blocks.push((row, block));
            }
        });
        painted
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let colors = cx.theme().colors.clone();
        // (Where it was laid out is this frame's only.)
        self.field.update(cx, |field, _| field.laid = None);
        let focus = self.field.read(cx).focus.clone();
        // A field that isn't focused keeps its selection, greyed, as macOS does.
        let selection_color = if focus.is_focused(window) { colors.selection } else { colors.pressed };
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.field.clone()), cx);
        // A drag that began in it goes on wherever the pointer goes, past its edges too (its own
        // move listener hears only the pointer over it).
        if self.field.read(cx).selecting {
            let field = self.field.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                if phase == gpui::DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    field.update(cx, |field, cx| field.drag_to(event.position, window, cx));
                }
            });
        }
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for pill in prepainted.chips.drain(..) {
                window.paint_quad(fill(pill, super::name_pill::fill(&colors)).corner_radii(super::name_pill::RADIUS));
            }
            for rect in prepainted.selection.drain(..) {
                window.paint_quad(fill(rect, selection_color));
            }
            // Paint the field's own lines, lent out of the field for the length of the paint.
            let laid_out = self.field.update(cx, |field, _| field.layout.as_mut().map(|l| std::mem::take(&mut l.lines)));
            let placeholder = prepainted.placeholder.take();
            let lent = placeholder.is_none();
            let lines = placeholder.or(laid_out).unwrap_or_default();
            let mut top = prepainted.origin.y;
            for (row, line) in lines.iter().enumerate() {
                if lent {
                    top = prepainted.origin.y + prepainted.tops[row];
                    let is_block = self.field.read(cx).layout.as_ref().is_some_and(|layout| layout.blocks.iter().any(|(ix, _, _)| *ix == row));
                    if is_block { continue; }
                }
                let rows = line.wrap_boundaries.len() + 1;
                line.paint(
                    point(prepainted.origin.x, top),
                    row_height(line, prepainted.line_height),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
                top += prepainted.line_height * rows as f32;
            }
            if lent {
                self.field.update(cx, |field, _| {
                    if let Some(layout) = field.layout.as_mut() {
                        layout.lines = lines;
                    }
                });
            }
            for (_, block) in &mut prepainted.blocks {
                block.paint(window, cx);
            }
            // With no frame to end at, text that goes on below fades.
            let field = self.field.read(cx);
            if field.inline && field.lines.is_some() && field.layout.as_ref().is_some_and(|layout| layout.content_height - field.scroll > bounds.size.height + px(1.)) {
                let under = colors.surface;
                let height = prepainted.line_height * 1.5;
                let edge = Bounds::new(point(bounds.left(), bounds.bottom() - height), size(bounds.size.width, height));
                window.paint_quad(fill(edge, gpui::linear_gradient(180., gpui::linear_color_stop(under.opacity(0.), 0.), gpui::linear_color_stop(under, 1.))));
            }
            if let Some(caret) = prepainted.caret.take() {
                window.paint_quad(fill(caret, colors.accent).corner_radii(px(1.)));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Font, transparent_black, transparent_white};

    #[gpui::test]
    fn only_an_offer_that_runs_past_two_rows_ends_in_an_ellipsis(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let (_, cx) = cx.add_window_view(|_, cx| TextField::new(cx).multi_line(1, 10));
        cx.update(|window, _| {
            let preview = |text: &str| {
                let (lines, _, _, height) = shape_offer(text, gpui::black(), Some(px(120.)), FieldType::default(), window);
                assert_eq!(height, TypeSize::Body.line_height() * 2.);
                lines.iter().map(|line| line.text.as_ref()).collect::<Vec<&str>>().join("\n")
            };
            assert_eq!(preview("One\nTwo"), "One\nTwo");
            assert_eq!(preview("One\nTwo\nThree"), "One\nTwo…");
            assert_eq!(preview("One\n\nThree"), "One\n…");
            let long = "Check the preview on mobile and desktop and send me the link.";
            assert!(long.starts_with(preview(long).strip_suffix('…').unwrap()));
        });
    }

    fn run(len: usize) -> TextRun {
        TextRun { len, font: Font::default(), color: transparent_black(), background_color: None, underline: None, strikethrough: None }
    }

    /// (start, end, underlined) of each run.
    fn spans(runs: &[TextRun]) -> Vec<(usize, usize, bool)> {
        let mut at = 0;
        runs.iter().map(|run| {
            at += run.len;
            (at - run.len, at, run.underline.is_some())
        }).collect()
    }

    /// Composing in Japanese beside a picture's chip: what's still being composed is underlined,
    /// as it is where there's no chip (#5230).
    #[test]
    fn what_an_input_method_composes_is_underlined_beside_a_chip() {
        // (Two colours told apart: the text's, and the accent the chips' words are in.)
        let (color, accent) = (transparent_black(), transparent_white());
        // "[shelf.png] にほんご": the chip's words 1..10, the composing 12..24.
        let text = "[shelf.png] にほんご";
        let runs = runs_of(text.len(), Some(&(12..24)), color, &[(1..10, Apart::Chip)], accent, run(text.len()));
        assert_eq!(spans(&runs), [(0, 1, false), (1, 10, false), (10, 12, false), (12, 24, true)]);
        assert_eq!(runs[1].color, accent, "the chip's words keep the accent");
        // Composing across a link's end: only the composing part is newly underlined.
        let runs = runs_of(20, Some(&(5..15)), color, &[(0..10, Apart::Link)], accent, run(20));
        assert_eq!(spans(&runs), [(0, 5, true), (5, 10, true), (10, 15, true), (15, 20, false)]);
        assert_eq!(runs[2].underline.and_then(|u| u.color), Some(color), "the composing underline is the text's colour");
        // Nothing set apart: as before.
        assert_eq!(spans(&runs_of(10, Some(&(2..4)), color, &[], accent, run(10))), [(0, 2, false), (2, 4, true), (4, 10, false)]);
    }
}
