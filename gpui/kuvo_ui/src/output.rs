//! What a step printed or changed, under its row: a command's output or a search's results in a
//! sunken well of monospaced lines, and a file's changes as a diff. Long ones are folded (a
//! command's to its last lines, anything else to its first), with a button that shows them whole
//! (and folds them again).
//!
//! The view that draws them owns whether each is shown whole, as it owns a thinking block's being
//! open: these hold no state.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::markdown::Selectable;
use crate::selection::{Lead, SelectableText, Unit};
use crate::theme::{
    APCA_FAINT, APCA_MUTED, ActiveTheme, StyledType, TypeSize, ensure_minimum_contrast, radius,
    space,
};

/// How many lines show before the rest is folded away.
pub const FOLDED: usize = 12;
/// The most lines shown whole: past this, the rest is counted, not drawn.
pub const MOST: usize = 400;
/// The most characters of one line shown: past this, it ends in "…" (a minified file's one line
/// would otherwise be laid out whole).
pub const LINE_MOST: usize = 400;

/// `line`, cut to [`LINE_MOST`] characters.
pub fn capped(line: &str) -> std::borrow::Cow<'_, str> {
    match line.char_indices().nth(LINE_MOST) {
        Some((at, _)) => format!("{}…", &line[..at]).into(),
        None => line.into(),
    }
}

type Toggle = Rc<dyn Fn(&mut Window, &mut App)>;

/// A command's output, or any step's text, in a sunken well.
#[derive(IntoElement)]
pub struct OutputWell {
    id: ElementId,
    text: SharedString,
    /// The command that printed it, shown first ("$ npm test").
    command: Option<SharedString>,
    whole: bool,
    on_toggle: Option<Toggle>,
    selectable: Option<Selectable>,
    /// How it folds: to its first lines or its last ones.
    shape: Shape,
    /// Its lines wrapped to the width it was last drawn at (kept by the view that draws it):
    /// nothing to scroll sideways to.
    wrap: Option<Rc<std::cell::Cell<gpui::Pixels>>>,
}

/// How a well folds what it printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// Its first lines (a search's results).
    #[default]
    Head,
    /// Its last lines, with how many came before them (a command's output: where it's got to, or
    /// how it ended).
    Tail,
}

/// `text` without the colour and cursor codes a terminal would act on; a line redrawn after a
/// carriage return (a progress bar) keeps only what it was redrawn to.
pub fn plain(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['\u{1b}', '\r']) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut back = false;
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek() {
                // CSI: up to its final byte.
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ST.
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' || (next == '\u{1b}' && chars.peek() == Some(&'\\')) {
                            if next == '\u{1b}' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        match ch {
            // (Back to the line's start: what's drawn next goes over it. Ended first, by "\r\n"
            // or as it's read so far, it keeps what it showed.)
            '\r' => back = true,
            '\n' => {
                back = false;
                out.push(ch);
            }
            _ => {
                if std::mem::take(&mut back) {
                    out.truncate(out.rfind('\n').map_or(0, |at| at + 1));
                }
                out.push(ch);
            }
        }
    }
    out.into()
}

impl OutputWell {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self { id: id.into(), text: text.into(), command: None, whole: false, on_toggle: None, selectable: None, shape: Shape::Head, wrap: None }
    }

    /// How it folds what it printed.
    pub fn shape(mut self, shape: Shape) -> Self {
        self.shape = shape;
        self
    }

    /// Its command and what it printed selectable in a transcript, as `[base, 0]` and `[base, 1]`
    /// ([`well_units`]).
    pub fn selectable(mut self, selectable: Selectable) -> Self {
        self.selectable = Some(selectable);
        self
    }

    pub fn command(mut self, command: impl Into<SharedString>) -> Self {
        self.command = Some(command.into());
        self
    }

    /// Whether it's shown whole, rather than folded to its first lines.
    pub fn whole(mut self, whole: bool) -> Self {
        self.whole = whole;
        self
    }

    /// Its long lines wrapped to the well's width, each row after a line's first hung
    /// [`HANG`] columns in (so it isn't read as a line of its own), and folded by the rows drawn.
    /// `width` keeps the width it was last drawn at: the first time, its lines show unwrapped.
    pub fn wrapped(mut self, width: Rc<std::cell::Cell<gpui::Pixels>>) -> Self {
        self.wrap = Some(width);
        self
    }

    /// Shows it whole, or folds it again (the fold's button).
    pub fn on_toggle(mut self, toggle: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(toggle));
        self
    }
}

/// How far a wrapped line's later rows hang in, in columns.
pub const HANG: usize = 2;

/// `text`'s lines as rows of at most `columns` characters: a long line breaks after its row's last
/// space, else at the column, and its later rows hang [`HANG`] in.
pub fn wrap_rows(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(HANG + 8);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let mut rest: Vec<char> = line.chars().collect();
        let mut first = true;
        loop {
            let room = if first { columns } else { columns - HANG };
            let lead = if first { String::new() } else { " ".repeat(HANG) };
            if rest.len() <= room {
                rows.push(lead + &rest.iter().collect::<String>());
                break;
            }
            let at = rest[..room].iter().rposition(|c| *c == ' ').filter(|at| *at > 0).map_or(room, |at| at + 1);
            rows.push(lead + rest[..at].iter().collect::<String>().trim_end());
            rest.drain(..at);
            first = false;
        }
    }
    rows
}

/// The lines that show of `count`, and what the fold's button says (none where all of them show).
pub fn fold(count: usize, whole: bool) -> (usize, Option<String>) {
    if count <= FOLDED + 2 {
        // Folding away a line or two hides nothing worth a button.
        return (count, None);
    }
    if whole {
        (count.min(MOST), Some("Show less".to_owned()))
    } else {
        (FOLDED, Some(if count > MOST { format!("Show the first {MOST} of {count} lines") } else { format!("Show all {count} lines") }))
    }
}

/// What a well shows of what it printed.
struct Lines {
    /// Its lines that show (none: it printed nothing).
    body: Option<String>,
    /// The fold's button.
    button: Option<String>,
    /// How many lines aren't drawn after those that show (its head shown whole past [`MOST`]).
    after: usize,
    /// How many lines aren't drawn before those that show (its tail).
    before: usize,
}

/// What a well of `shape` shows of `text`.
fn shown_lines(text: &str, whole: bool, shape: Shape) -> Lines {
    // (Borrowed, and only the lines that show are made plain: a long output streams in.)
    let text = text.trim_matches(['\n', '\r']);
    let lines: Vec<&str> = if text.is_empty() { Vec::new() } else { text.split('\n').collect() };
    let total = lines.len();
    let join = |shown: &[&str]| (!shown.is_empty()).then(|| shown.iter().map(|line| capped(&plain(line)).into_owned()).collect::<Vec<_>>().join("\n"));
    match shape {
        Shape::Head => {
            let (shown, button) = fold(total, whole);
            Lines { body: join(&lines[..shown]), button, after: total.saturating_sub(MOST), before: 0 }
        }
        Shape::Tail => {
            let (shown, mut button) = fold(total, whole);
            if !whole && total > MOST {
                button = Some(format!("Show the last {MOST} of {total} lines"));
            }
            let from = total - shown;
            Lines { body: join(&lines[from..]), button, after: 0, before: from }
        }
    }
}

/// The selectable text of a well (as [`OutputWell`] draws it, under `base`): its command, then
/// what it printed that shows.
pub fn well_units(text: &str, command: Option<&str>, whole: bool, base: &[u32]) -> Vec<Unit> {
    well_units_shaped(text, command, whole, Shape::Head, base)
}

/// [`well_units`], for a well of `shape`.
pub fn well_units_shaped(text: &str, command: Option<&str>, whole: bool, shape: Shape, base: &[u32]) -> Vec<Unit> {
    let at = |n: u32| [base, &[n]].concat();
    let mut units = Vec::new();
    if let Some(command) = command {
        units.push(Unit::new(&at(0), format!("$ {command}"), Lead::Paragraph));
    }
    if let Some(body) = shown_lines(text, whole, shape).body {
        units.push(Unit::new(&at(1), body, if units.is_empty() { Lead::Paragraph } else { Lead::Line }));
    }
    units
}

impl RenderOnce for OutputWell {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state((self.id.clone(), "horizontal"), cx, |_, _| gpui::ScrollHandle::new()).read(cx).clone();
        let c = &cx.theme().colors;
        // (Wrapped: the rows drawn are folded, and the button counts the lines it has.)
        let columns = self.wrap.as_ref().map(|width| width.get()).filter(|width| *width > px(0.)).map(|width| {
            let size = TypeSize::Caption.size();
            let font = window.text_system().resolve_font(&gpui::font(crate::theme::MONO_FONT));
            let cell = window.text_system().advance(font, size, 'm').map(|advance| advance.width).unwrap_or(size * 0.6);
            (f32::from(width - space::S3 * 2. - px(2.)) / f32::from(cell)).floor().max(1.) as usize
        });
        let (rows, lines_count) = match columns {
            Some(columns) => {
                let plain_text: Vec<String> = self.text.trim_matches(['\n', '\r']).split('\n').map(|line| capped(&plain(line)).into_owned()).collect();
                (Some(wrap_rows(&plain_text.join("\n"), columns).join("\n")), plain_text.len())
            }
            None => (None, 0),
        };
        let Lines { body, mut button, after, before } = shown_lines(rows.as_deref().unwrap_or(&self.text), self.whole, self.shape);
        if rows.is_some() && !self.whole && button.is_some() {
            button = Some(format!("Show all {lines_count} lines"));
        }
        let unit = |n: u32| self.selectable.as_ref().map(|sel| sel.unit(&[n]));
        let id = self.id.clone();
        let command = self.command.map(|command| div().text_color(c.text_muted).child(SelectableText::new((id.clone(), "command"), format!("$ {command}")).selectable(unit(0)).horizontal_scroll(Some(scroll.clone()))));
        let empty = body.is_none();
        let body = body.map(|body| div().text_color(c.text).child(SelectableText::new((id.clone(), "body"), body).selectable(unit(1)).horizontal_scroll(Some(scroll.clone()))));
        let empty = empty.then(|| div().text_color(c.text_faint).child("No output"));
        let more = (self.whole && after > 0).then(|| div().text_color(c.text_faint).child(format!("… and {after} more lines")));
        let selector = self.id.to_string();
        let earlier_selector = format!("{selector}-earlier");
        let earlier = (before > 0).then(|| div().debug_selector(move || earlier_selector).text_color(c.text_faint).child(earlier_lines(before)));
        // (A wrapped well keeps its width as drawn: drawn again at once where it changed.)
        let measure = self.wrap.clone().map(|width| {
            gpui::canvas(move |bounds, window, cx| {
                if width.replace(bounds.size.width) != bounds.size.width {
                    window.defer(cx, |window, _| window.refresh());
                }
            }, |_, _, _, _| {}).absolute().top_0().left_0().size_full()
        });
        well(self.id.clone(), cx)
            .relative()
            .children(measure)
            .debug_selector(move || selector)
            .child(
                // (A flex row, so what's in it takes its own width and scrolls sideways: in a
                // block it would be held to the well's.)
                div()
                    .id(self.id.clone())
                    .flex()
                    .w_full()
                    .overflow_x_scroll().track_scroll(&scroll)
                    .restrict_scroll_to_axis()
                    .text_mono(TypeSize::Small)
                    .whitespace_nowrap()
                    .child(div().flex().flex_col().flex_none().gap(space::S0_5).px(space::S3).py(space::S2).children(command).children(earlier).children(body).children(empty).children(more)),
            )
            .children(fold_button(self.id, button, self.on_toggle, cx))
    }
}

/// The line over a well's last lines: how many it printed before them.
pub fn earlier_lines(before: usize) -> String {
    format!("… {before} earlier {}", if before == 1 { "line" } else { "lines" })
}

/// The sunken well every output sits in.
fn well(_id: ElementId, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div().flex().flex_col().w_full().rounded(radius::NAV).border_1().border_color(c.border).bg(c.sunken).overflow_hidden()
}

/// The fold's button, along the well's foot.
fn fold_button(id: ElementId, label: Option<String>, toggle: Option<Toggle>, cx: &App) -> Option<AnyElement> {
    let c = &cx.theme().colors;
    let label = label?;
    let hover = c.hover;
    Some(
        div()
            .id((id.clone(), "fold"))
            .debug_selector(move || format!("{id}-fold"))
            .flex()
            .items_center()
            .h(px(26.))
            .px(space::S3)
            .relative()
            .child(crate::Divider::row_edge(space::S3).top_0())
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when_some(toggle, |d, toggle| d.on_click(move |_, window, cx| toggle(window, cx)))
            .child(label)
            .into_any_element(),
    )
}

/// One line of a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub text: String,
    /// Its number before the change and after it, where it has one.
    pub old: Option<u32>,
    pub new: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// Where a hunk starts (`@@ -12,4 +12,6 @@`): shown as a quiet gap.
    Hunk,
    Context,
    Added,
    Removed,
}

/// A unified patch's lines, numbered: its file headers (`diff --git`, `---`, `+++`, `index`) left
/// out, each hunk starting where its header says.
pub fn parse_patch(patch: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@") {
            // `@@ -a[,b] +c[,d] @@ …`
            let mut numbers = header.split_whitespace();
            let start = |part: Option<&str>, sign: char| part.and_then(|p| p.strip_prefix(sign)).and_then(|p| p.split(',').next()).and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
            old = start(numbers.next(), '-');
            new = start(numbers.next(), '+');
            in_hunk = true;
            lines.push(DiffLine { kind: LineKind::Hunk, text: String::new(), old: None, new: None });
            continue;
        }
        if !in_hunk {
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => (LineKind::Added, &line[1..]),
            Some('-') => (LineKind::Removed, &line[1..]),
            Some(' ') => (LineKind::Context, &line[1..]),
            // "\ No newline at end of file", and anything else a hunk doesn't number.
            Some('\\') => continue,
            None => (LineKind::Context, ""),
            Some(_) => {
                in_hunk = false;
                continue;
            }
        };
        let (at_old, at_new) = match kind {
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
            _ => (Some(old), Some(new)),
        };
        if at_old.is_some() {
            old += 1;
        }
        if at_new.is_some() {
            new += 1;
        }
        lines.push(DiffLine { kind, text: text.to_owned(), old: at_old, new: at_new });
    }
    // A hunk's start before the first lines says nothing: it's dropped there.
    if matches!(lines.first(), Some(DiffLine { kind: LineKind::Hunk, .. })) {
        lines.remove(0);
    }
    lines
}

/// How many unchanged lines show each side of a change when the rest fold away.
pub const AROUND: usize = 3;

/// One row of a diff whose unchanged stretches fold: a line (by its index), or a fold standing for
/// `count` unchanged lines from `start`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Line(usize),
    Fold { start: usize, count: usize },
}

/// A diff's rows with each long unchanged stretch folded, [`AROUND`] lines kept each side of a
/// change (none at the file's ends), unless its fold is in `opened` (by its `start`). A stretch of
/// no more than [`AROUND`] more lines than it keeps stays whole: folding a few hides nothing.
pub fn fold_unchanged(lines: &[DiffLine], opened: &HashSet<usize>) -> Vec<Shown> {
    let unchanged = |line: &DiffLine| line.kind == LineKind::Context;
    let mut rows = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if !unchanged(&lines[at]) {
            rows.push(Shown::Line(at));
            at += 1;
            continue;
        }
        let mut end = at + 1;
        while end < lines.len() && unchanged(&lines[end]) {
            end += 1;
        }
        let keep_start = if at == 0 || lines[at - 1].kind == LineKind::Hunk { 0 } else { AROUND };
        let keep_end = if end == lines.len() || lines[end].kind == LineKind::Hunk { 0 } else { AROUND };
        let (start, stop) = (at + keep_start.min(end - at), end.saturating_sub(keep_end).max(at));
        if stop > start && stop - start > AROUND && !opened.contains(&start) {
            rows.extend((at..start).map(Shown::Line));
            rows.push(Shown::Fold { start, count: stop - start });
            rows.extend((stop..end).map(Shown::Line));
        } else {
            rows.extend((at..end).map(Shown::Line));
        }
        at = end;
    }
    rows
}

type Expand = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A file's changes, as a diff: an optional title with what was added and removed, then its
/// lines, numbered, each added or removed one on its wash.
#[derive(IntoElement)]
pub struct DiffView {
    id: ElementId,
    lines: Rc<Vec<DiffLine>>,
    title: Option<SharedString>,
    counts: Option<(usize, usize)>,
    whole: bool,
    on_toggle: Option<Toggle>,
    /// Its unchanged stretches folded (but those opened), each fold opening on a click.
    folding: Option<(Rc<HashSet<usize>>, Expand)>,
    selectable: Option<Selectable>,
    /// Flush with the view it's in (no well around it).
    flush: bool,
    /// Its lines coloured as code in this language.
    language: Option<SharedString>,
    /// Words rather than code: wrapped, without line numbers.
    prose: bool,
}

impl DiffView {
    pub fn new(id: impl Into<ElementId>, lines: Rc<Vec<DiffLine>>) -> Self {
        Self { id: id.into(), lines, title: None, counts: None, whole: false, on_toggle: None, folding: None, selectable: None, flush: false, language: None, prose: false }
    }

    /// Shown whole but for its long unchanged stretches, each folded to a row that opens it (a
    /// whole file's diff, as a Changes panel shows one): `opened`, the folds opened by their start.
    pub fn folding(mut self, opened: Rc<HashSet<usize>>, expand: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.folding = Some((opened, Rc::new(expand)));
        self
    }

    /// The file's name over its lines (several files, or one that was added or deleted).
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Lines added and removed, beside the title.
    pub fn counts(mut self, added: usize, removed: usize) -> Self {
        self.counts = Some((added, removed));
        self
    }

    /// Flush with the view it's in, without the well around it (a Changes tab's files).
    pub fn flush(mut self) -> Self {
        self.flush = true;
        self
    }

    /// What changes in a text people read: its lines wrap, and have only their sign before them.
    pub fn prose(mut self) -> Self {
        self.prose = true;
        self
    }

    /// Each line coloured as code in `language` (its file's extension).
    pub fn language(mut self, language: impl Into<SharedString>) -> Self {
        let language: SharedString = language.into();
        self.language = (!language.is_empty()).then_some(language);
        self
    }

    pub fn whole(mut self, whole: bool) -> Self {
        self.whole = whole;
        self
    }

    pub fn on_toggle(mut self, toggle: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(toggle));
        self
    }

    /// Its lines' text selectable in a transcript, each as `[base, its index]` ([`diff_units`]);
    /// their numbers and signs aren't.
    pub fn selectable(mut self, selectable: Selectable) -> Self {
        self.selectable = Some(selectable);
        self
    }
}

/// The selectable text of a diff folded to its first lines (as [`DiffView`] draws one without
/// [`DiffView::folding`], under `base`): each line that shows, without its number or sign.
pub fn diff_units(lines: &[DiffLine], whole: bool, base: &[u32]) -> Vec<Unit> {
    let (shown, _) = fold(lines.len(), whole);
    let mut units = Vec::new();
    for (ix, line) in lines.iter().enumerate().take(shown.min(MOST)) {
        if line.kind == LineKind::Hunk {
            continue;
        }
        let lead = if units.is_empty() { Lead::Paragraph } else { Lead::Line };
        units.push(Unit::new(&[base, &[ix as u32]].concat(), capped(&line.text).into_owned(), lead));
    }
    units
}

impl RenderOnce for DiffView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state((self.id.clone(), "horizontal"), cx, |_, _| gpui::ScrollHandle::new()).read(cx).clone();
        let c = cx.theme().colors.clone();
        // Folded by its unchanged stretches, or to its first lines.
        let (shown, button, unshown): (Vec<Shown>, Option<String>, usize) = match &self.folding {
            Some((opened, _)) => {
                let rows = fold_unchanged(&self.lines, opened);
                let unshown = rows.len().saturating_sub(MOST);
                (rows.into_iter().take(MOST).collect(), None, unshown)
            }
            None => {
                let (shown, button) = fold(self.lines.len(), self.whole);
                ((0..shown.min(MOST)).map(Shown::Line).collect(), button, if self.whole { self.lines.len().saturating_sub(MOST) } else { 0 })
            }
        };
        // The gutter's width: the widest number shown.
        let widest = self.lines.iter().filter_map(|line| line.new.max(line.old)).max().unwrap_or(1).to_string().len();
        let gutter = px(8. * widest as f32 + 8.);
        let number = |n: Option<u32>, color: gpui::Hsla| div().w(gutter).flex_none().text_right().pr(space::S1).text_color(color).child(n.map(|n| n.to_string()).unwrap_or_default());
        let expand = self.folding.as_ref().map(|(_, expand)| expand.clone());
        let language = self.language.clone();
        let id = self.id.clone();
        let selectable = self.selectable.clone();
        let base_bg = if self.flush { c.surface } else { c.sunken };
        // Each row in two parts: its numbers and sign in a gutter that stays put, and its code,
        // which scrolls sideways under the gutter's edge.
        let rows: Vec<(AnyElement, AnyElement)> = shown.iter().map(|row| {
            let (line, ix) = match *row {
                Shown::Line(ix) => (&self.lines[ix], ix),
                Shown::Fold { start, count } => {
                    let pressed = c.pressed;
                    let fold_color = ensure_minimum_contrast(c.text_muted, base_bg.blend(c.hover), APCA_MUTED);
                    // (One row in two parts, both opening it; its words' part lights under the
                    // pointer, the gutter's stays as it is.)
                    let part = |which: &'static str| {
                        let expand = expand.clone();
                        div()
                            .id((id.clone(), SharedString::from(format!("unchanged-{start}-{which}"))))
                            .h(px(22.))
                            .bg(c.hover)
                            .cursor_pointer()
                            .when(which == "code", |d| d.hover(move |s| s.bg(pressed)))
                            .when_some(expand, |d, expand| d.on_click(move |_, window, cx| expand(start, window, cx)))
                    };
                    let selector = format!("{id}-unchanged-{start}");
                    return (
                        part("gutter").w(gutter + gutter + px(16.)).into_any_element(),
                        part("code")
                            .debug_selector(move || selector)
                            .flex()
                            .items_center()
                            .w_full()
                            .text_ui(TypeSize::Caption)
                            .text_color(fold_color)
                            .child(if count == 1 { "1 unchanged line".to_owned() } else { format!("{count} unchanged lines") })
                            .into_any_element(),
                    );
                }
            };
            let (wash, sign, sign_color) = match line.kind {
                LineKind::Added => (Some(c.diff_added_wash), "+", c.diff_added),
                LineKind::Removed => (Some(c.diff_removed_wash), "-", c.diff_removed),
                _ => (None, " ", c.text_faint),
            };
            if line.kind == LineKind::Hunk {
                return (div().h(px(10.)).bg(c.hover).into_any_element(), div().w_full().h(px(10.)).bg(c.hover).into_any_element());
            }
            let row_bg = wash.map_or(base_bg, |wash| base_bg.blend(wash));
            let line_number_color = if wash.is_some() {
                ensure_minimum_contrast(c.syntax.line_number, row_bg, 18.0)
            } else {
                c.syntax.line_number
            };
            let sign_color = ensure_minimum_contrast(sign_color, row_bg, if wash.is_some() { APCA_MUTED } else { APCA_FAINT });
            let plain_color = ensure_minimum_contrast(c.syntax.plain, row_bg, APCA_MUTED);
            let numbers = if self.prose {
                div().when_some(wash, |d, wash| d.bg(wash)).w(crate::proposal::SIDE + space::S5).pl(crate::proposal::SIDE).text_color(sign_color).child(sign)
            } else {
                div()
                .flex()
                .when_some(wash, |d, wash| d.bg(wash))
                .child(number(line.old, line_number_color))
                .child(number(line.new, line_number_color))
                .child(div().w(px(16.)).flex_none().text_center().text_color(sign_color).child(sign))
            };
            let code = div().w_full().min_h(TypeSize::Small.line_height()).pr(space::S3).when_some(wash, |d, wash| d.bg(wash)).text_color(plain_color).child({
                let text = if self.prose { line.text.clone() } else { capped(&line.text).into_owned() };
                let text_runs = language.as_ref().map(|language| crate::code_block::runs_on(&text, language, &c.syntax, row_bg));
                let text = SelectableText::new((id.clone(), SharedString::from(format!("line-{ix}"))), text).selectable(selectable.as_ref().map(|sel| sel.unit(&[ix as u32]))).horizontal_scroll((!self.prose).then(|| scroll.clone()));
                match text_runs {
                    Some(text_runs) => text.runs(text_runs),
                    None => text,
                }
            });
            (numbers.into_any_element(), code.into_any_element())
        }).collect();
        // (Words wrap, so each line's sign is beside it rather than in a column that stays put.)
        let (wrapped, rows) = if self.prose { (rows, Vec::new()) } else { (Vec::new(), rows) };
        let wrapped = wrapped.into_iter().map(|(sign, words)| div().w_full().flex().items_stretch().child(div().flex_none().flex().child(sign)).child(div().flex_1().min_w_0().child(words)));
        let (gutters, codes): (Vec<AnyElement>, Vec<AnyElement>) = rows.into_iter().unzip();
        let header = self.title.clone().map(|title| {
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .h(px(28.))
                .px(space::S3)
                .relative()
                .child(crate::Divider::row_edge(space::S3).bottom_0())
                .text_ui(TypeSize::Caption)
                .child(div().min_w_0().truncate().text_color(c.text).child(title))
                .children(self.counts.map(|(added, removed)| {
                    div().flex().flex_none().gap(space::S1).child(div().text_color(c.diff_added).child(format!("+{added}"))).child(div().text_color(c.diff_removed).child(format!("−{removed}")))
                }))
        });
        let more = (unshown > 0).then(|| div().px(space::S3).pb(space::S1).text_mono(TypeSize::Small).text_color(c.text_faint).child(format!("… and {unshown} more lines")));
        let selector = self.id.to_string();
        let flush = self.flush;
        well(self.id.clone(), cx)
            .when(flush, |d| d.rounded(px(0.)).border_0().bg(gpui::transparent_black()))
            .debug_selector(move || selector)
            .children(header)
            .when(self.prose, |d| d.child(div().w_full().py(space::S1).text_mono(TypeSize::Small).children(wrapped)))
            .when(!self.prose, |d| d.child(
                div()
                    .flex()
                    .w_full()
                    .text_mono(TypeSize::Small)
                    .whitespace_nowrap()
                    .child({
                        let selector = format!("{}-gutter", self.id);
                        div().debug_selector(move || selector).flex().flex_col().flex_none().py(space::S1).children(gutters)
                    })
                    .child(
                        // (A flex row, so its lines take their own width and scroll sideways: a
                        // trackpad's sideways swipe, or Shift and the wheel. Up and down is the
                        // conversation's.)
                        div()
                            .id(self.id.clone())
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll().track_scroll(&scroll)
                            .restrict_scroll_to_axis()
                            .child(div().flex().flex_col().flex_none().min_w_full().py(space::S1).children(codes)),
                    ),
            ))
            .children(more)
            .children(fold_button(self.id, button, self.on_toggle, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long line wraps to the columns there are, after its last space that fits, and
    /// its later rows hang in; short lines stay as they are.
    #[test]
    fn a_long_line_wraps_and_its_later_rows_hang() {
        let rows = wrap_rows("curl -sf -H \"Authorization: Bearer $KEY\" https://api.example.test/v1/models\nok", 30);
        assert_eq!(rows, [
            "curl -sf -H \"Authorization:",
            "  Bearer $KEY\"",
            "  https://api.example.test/v1/",
            "  models",
            "ok",
        ]);
        assert!(rows.iter().all(|row| row.chars().count() <= 30));
        assert_eq!(wrap_rows("abcdefghijklmnopqrstuvwxyz", 12), ["abcdefghijkl", "  mnopqrstuv", "  wxyz"]);
    }

    /// A command's well, a diff and a code block in a column narrower than their longest lines.
    struct Narrow {
        selection: crate::selection::SelectionState,
        focus: gpui::FocusHandle,
    }

    const LONG: &str = "Compiling kuvo-box v0.1.0 (/Users/sam/.kuvo-code/tmp/sol/box/crates/kuvo_box) with every feature and the end of the line";
    const PATCH: &str = "@@ -1,1 +1,2 @@\n fn keep() {}\n+description: a memory that says what it holds in one long line, cut off at the card's edge until now\n";

    impl gpui::Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            // (In a transcript's selection area, as a conversation draws them: what's laid out is
            // where it is this frame.)
            let blocks = div()
                .w(px(320.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().h(px(120.)).child(OutputWell::new("well", LONG).command("cargo build").selectable(Selectable::new(self.selection.clone(), "well", &[]))))
                .child(div().h(px(120.)).child(DiffView::new("diff", Rc::new(parse_patch(PATCH))).selectable(Selectable::new(self.selection.clone(), "diff", &[]))))
                .child(crate::code_block::CodeBlock::new("code", LONG).selectable(Some((self.selection.clone(), crate::selection::UnitId::new("code".to_owned(), &[])))));
            crate::selection::SelectionArea::new(self.selection.clone(), self.focus.clone(), blocks)
        }
    }

    /// The user's (11-17, 11-28): a command's output and a diff cut their long lines at the card's
    /// edge, with no way to scroll sideways. A sideways swipe (or Shift and the wheel, which a Mac
    /// sends as one) over either scrolls it to the end of its lines; the diff's line numbers stay
    /// put; a swipe up or down leaves them where they are, for the conversation to scroll.
    #[gpui::test]
    fn wide_blocks_scroll_sideways_and_the_diffs_numbers_stay(cx: &mut gpui::TestAppContext) {
        use gpui::{Pixels, ScrollDelta, ScrollEvent, point};
        cx.update(|cx| crate::Theme::init(crate::Appearance::Light, cx));
        let selection = crate::selection::SelectionState::new();
        let (_, cx) = cx.add_window_view(|_, cx| Narrow { selection: selection.clone(), focus: cx.focus_handle() });
        cx.run_until_parked();
        let at = |cx: &mut gpui::VisualTestContext, row: &str, path: &[u32], offset: usize| {
            cx.update(|_, _| selection.point_for(&crate::selection::UnitId::new(row.to_owned(), path), offset).expect("drawn"))
        };
        // (The pointer over it first, as a trackpad's is; each swipe a gesture of its own.)
        let scroll = |cx: &mut gpui::VisualTestContext, over: gpui::Point<Pixels>, by: gpui::Point<Pixels>| {
            cx.simulate_mouse_move(over, None, gpui::Modifiers::default());
            cx.run_until_parked();
            cx.simulate_event(ScrollEvent { position: over, delta: ScrollDelta::Pixels(by), touch_phase: gpui::TouchPhase::Started, ..Default::default() });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        // Long lines in output and code scroll independently.
        for (row, path) in [("well", &[1][..]), ("code", &[][..])] {
            let end = at(cx, row, path, LONG.len());
            assert!(end.x > px(320.), "{row} runs past the card: {end:?}");
            scroll(cx, point(px(100.), end.y), point(px(0.), px(-200.)));
            assert_eq!(at(cx, row, path, LONG.len()), end, "up and down doesn't move {row} sideways");
            scroll(cx, point(px(100.), end.y), point(px(-2000.), px(0.)));
            let scrolled = at(cx, row, path, LONG.len());
            assert!(scrolled.x <= px(320.) && scrolled.x < end.x, "scrolled to the end of {row}: {scrolled:?}");
        }

        // The diff: its added line's end comes into view; its numbers don't move.
        let line = parse_patch(PATCH)[1].text.clone();
        let (start, end) = (at(cx, "diff", &[1], 0), at(cx, "diff", &[1], line.len()));
        assert!(end.x > px(320.), "its line runs past the card: {end:?}");
        let numbers = cx.debug_bounds("diff-gutter").expect("its numbers");
        scroll(cx, point(px(200.), end.y), point(px(-2000.), px(0.)));
        let scrolled = at(cx, "diff", &[1], line.len());
        assert!(scrolled.x <= px(320.) && scrolled.x < end.x, "scrolled to its end: {scrolled:?}");
        assert!(at(cx, "diff", &[1], 0).x < start.x, "its code moved");
        assert_eq!(cx.debug_bounds("diff-gutter"), Some(numbers), "its numbers stayed put");
        // A click along the bottom edge must not grab a track and jump back to the start.
        cx.simulate_click(point(numbers.right() + px(4.), numbers.bottom() - px(2.)), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(at(cx, "diff", &[1], line.len()), scrolled, "the bottom edge belongs to the diff");
    }

    #[test]
    fn a_patch_reads_as_numbered_lines_without_its_headers() {
        let patch = "diff --git a/Form.tsx b/Form.tsx\nindex 1..2 100644\n--- a/Form.tsx\n+++ b/Form.tsx\n@@ -10,3 +10,4 @@ function save()\n   try {\n-    reset();\n+    await post();\n+    reset();\n   }\n\\ No newline at end of file\n@@ -40,1 +41,1 @@\n-a\n+b\n";
        let lines = parse_patch(patch);
        let kinds: Vec<LineKind> = lines.iter().map(|line| line.kind).collect();
        use LineKind::*;
        assert_eq!(kinds, [Context, Removed, Added, Added, Context, Hunk, Removed, Added]);
        assert_eq!((lines[0].old, lines[0].new), (Some(10), Some(10)));
        assert_eq!((lines[1].old, lines[1].new), (Some(11), None));
        assert_eq!((lines[3].old, lines[3].new), (None, Some(12)));
        assert_eq!((lines[4].old, lines[4].new), (Some(12), Some(13)));
        assert_eq!((lines[6].old, lines[7].new), (Some(40), Some(41)));
        assert_eq!(lines[2].text, "    await post();");
    }

    fn lines(kinds: &str) -> Vec<DiffLine> {
        kinds
            .chars()
            .map(|kind| DiffLine {
                kind: match kind {
                    '+' => LineKind::Added,
                    '-' => LineKind::Removed,
                    '@' => LineKind::Hunk,
                    _ => LineKind::Context,
                },
                text: String::new(),
                old: None,
                new: None,
            })
            .collect()
    }

    #[test]
    fn a_whole_files_unchanged_stretches_fold_around_its_changes() {
        // Ten unchanged, a change, ten unchanged, a change, two unchanged.
        let diff = lines("..........+..........-..");
        let rows = fold_unchanged(&diff, &HashSet::new());
        use Shown::*;
        assert_eq!(rows[0], Fold { start: 0, count: 7 }, "the file's start keeps only what's next to the change");
        assert_eq!(&rows[1..5], &[Line(7), Line(8), Line(9), Line(10)]);
        // Between the changes: three kept each side, four folded.
        assert_eq!(&rows[5..12], &[Line(11), Line(12), Line(13), Fold { start: 14, count: 4 }, Line(18), Line(19), Line(20)]);
        // A short stretch at the end stays whole.
        assert_eq!(&rows[12..], &[Line(21), Line(22), Line(23)]);
        // Opened, a fold shows its lines.
        let opened = fold_unchanged(&diff, &HashSet::from([14]));
        assert!(opened.contains(&Line(15)) && !opened.iter().any(|row| matches!(row, Fold { start: 14, .. })));
        // Few unchanged lines between changes fold nothing.
        assert!(fold_unchanged(&lines("+.......-"), &HashSet::new()).iter().all(|row| matches!(row, Line(_))));
    }

    #[test]
    fn long_output_folds_to_its_first_lines_and_a_short_one_never_does() {
        assert_eq!(fold(5, false), (5, None));
        // Two more than the fold: shown whole, not behind a button.
        assert_eq!(fold(FOLDED + 2, false), (FOLDED + 2, None));
        assert_eq!(fold(240, false), (FOLDED, Some("Show all 240 lines".into())));
        assert_eq!(fold(240, true), (240, Some("Show less".into())));
        assert_eq!(fold(5000, true), (MOST, Some("Show less".into())));
        assert_eq!(fold(5000, false).1.as_deref(), Some("Show the first 400 of 5000 lines"));
    }

    fn numbered(count: usize) -> String {
        (0..count).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_commands_output_folds_to_its_last_lines_and_a_searchs_to_its_first() {
        // Its end: the last 12, how many came before them, and Show all.
        let tail = shown_lines(&numbered(200), false, Shape::Tail);
        assert_eq!(tail.body.as_deref(), Some(numbered(200).lines().skip(188).collect::<Vec<_>>().join("\n").as_str()));
        assert_eq!((tail.before, tail.after, tail.button.as_deref()), (188, 0, Some("Show all 200 lines")));
        assert_eq!(earlier_lines(188), "… 188 earlier lines");
        assert_eq!(earlier_lines(1), "… 1 earlier line");
        // Whole: all of it, nothing before it.
        let whole = shown_lines(&numbered(200), true, Shape::Tail);
        assert_eq!((whole.body.map(|body| body.lines().count()), whole.before, whole.button.as_deref()), (Some(200), 0, Some("Show less")));
        // Past the most shown whole: its last 400, said so.
        let long = shown_lines(&numbered(5000), false, Shape::Tail);
        assert_eq!(long.button.as_deref(), Some("Show the last 400 of 5000 lines"));
        let long = shown_lines(&numbered(5000), true, Shape::Tail);
        assert_eq!((long.body.as_deref().and_then(|body| body.lines().next()), long.before), (Some("line 4600"), 4600));
        // Short: all of it, nothing folded.
        let short = shown_lines(&numbered(3), false, Shape::Tail);
        assert_eq!((short.body.as_deref(), short.before, short.button), (Some("line 0\nline 1\nline 2"), 0, None));
        // A search's: its first lines.
        let head = shown_lines(&numbered(30), false, Shape::Head);
        assert_eq!((head.body.map(|body| body.lines().last().map(str::to_owned)), head.before), (Some(Some("line 11".to_owned())), 0));
    }

    #[test]
    fn what_shows_is_plain_and_a_redrawn_line_keeps_only_its_last_drawing() {
        assert_eq!(plain("\u{1b}[1;32mCompiling\u{1b}[0m kuvo"), "Compiling kuvo");
        assert_eq!(plain("\u{1b}]8;;https://kuvo.dev\u{7}link\u{1b}]8;;\u{1b}\\ end"), "link end");
        // A progress bar redrawn in place, after a carriage return: its last drawing.
        assert_eq!(plain("done\n 10%\r 50%\r100%\nnext"), "done\n100%\nnext");
        // A line's own end ("\r\n", or a last "\r" not yet drawn over) keeps it.
        assert_eq!(plain("one\r\ntwo\r"), "one\ntwo");
        // So does one ended through a terminal ("\r\r\n"), or after a code that draws nothing.
        assert_eq!(plain("ok\r\r\nnext"), "ok\nnext");
        assert_eq!(plain("Done\r\u{1b}[0m\nnext"), "Done\nnext");
        assert!(matches!(plain("as it is"), std::borrow::Cow::Borrowed(_)));
        // In a well, each line shown made plain.
        let well = shown_lines("a\r\n\u{1b}[32mok\u{1b}[0m\r\n", false, Shape::Tail);
        assert_eq!(well.body.as_deref(), Some("a\nok"));
    }

    #[test]
    fn a_long_line_is_cut_where_it_would_never_be_read() {
        let long = "é".repeat(LINE_MOST + 50);
        assert_eq!(capped(&long).chars().count(), LINE_MOST + 1);
        assert!(capped(&long).ends_with('…'));
        assert_eq!(capped("short"), "short");
    }
}
