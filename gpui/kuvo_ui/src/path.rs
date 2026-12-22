//! Path lines: a folder or a file's place on one line, cut in its middle where it's long, and the
//! one rule every cut name and path in the app follows.

use gpui::{App, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString, Styled, TextRun, Window, WindowTextSystem, div, prelude::FluentBuilder as _, px};

use crate::theme::{ActiveTheme, StyledType, TypeSize, UI_FONT};

/// `text` in at most `most` characters, cut in its middle with … where it's longer.
///
/// A path (with `/`, or `\` on Windows) is cut at its folders' edges: its first folders and its
/// last ones, with … between, and its own name always whole. A name keeps its start and its end:
/// the end keeps the extension and the three characters before it, and at least a third of what's
/// shown, so names that differ only near their end stay apart ("Pasted….46.png").
pub fn middle_cut(text: &str, most: usize) -> String {
    let path = text.contains('/') || text.contains('\\');
    if path { cut_path(text, most) } else { cut_name(text, most) }
}

/// `text` cut in its middle as [`middle_cut`] cuts it, to as many characters as fit `width` in the
/// UI font at `size` (measured): one cut, so nothing cuts it again at its end. Whole where it fits.
pub fn middle_cut_to_fit(text: &str, width: Pixels, size: Pixels, cx: &App) -> String {
    let system = cx.text_system();
    let font = system.resolve_font(&gpui::font(UI_FONT));
    let fallback = system.em_advance(font, size).unwrap_or(size);
    // (The letters' own widths added up: quick, and near enough to pass over most cuts, but short of
    // what the line takes once it's laid out. Only a cut that passes it is laid out.)
    let near = |shown: &str| shown.chars().map(|ch| system.advance(font, size, ch).map_or(fallback, |advance| advance.width)).fold(px(0.), |sum, width| sum + width);
    let room = width - px(1.);
    let fits = |shown: &str| near(shown) <= room + px(2.) && text_width(shown, size, cx) <= room;
    if fits(text) {
        return text.to_owned();
    }
    let count = text.chars().count();
    (10..count).rev().map(|most| middle_cut(text, most)).find(|shown| fits(shown)).unwrap_or_else(|| middle_cut(text, 10))
}

/// How wide `text` is laid out on one line in the UI font at `size`: laid out as it's drawn, its
/// letters' spacing with it (their own widths added up come short, and a column that narrow breaks
/// its word in two).
pub fn text_width(text: &str, size: Pixels, cx: &App) -> Pixels {
    let run = TextRun { len: text.len(), font: gpui::font(UI_FONT), color: Hsla::default(), background_color: None, underline: None, strikethrough: None };
    WindowTextSystem::new(cx.text_system().clone()).layout_line(text, size, &[run], None).width
}

fn cut_name(name: &str, most: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    // (Under ten characters there's no room for both ends to say anything.)
    if chars.len() <= most || most < 10 {
        return name.to_owned();
    }
    let extension = name.rfind('.').filter(|at| *at > 0).map(|at| name[at..].chars().count()).filter(|len| *len <= 6).unwrap_or(0);
    let tail = (most / 3).clamp(4, 11).max(if extension > 0 { extension + 3 } else { 0 }).min(most - 4);
    let head = most - tail - 1;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}

fn cut_path(path: &str, most: usize) -> String {
    // (A Windows computer's folders are parted by `\`.)
    let sep = if path.contains('\\') && !path.contains('/') { "\\" } else { "/" };
    let parts: Vec<&str> = path.split(sep).collect();
    if path.chars().count() <= most || parts.len() < 3 {
        return path.to_owned();
    }
    let shown = |head: usize, tail: usize| format!("{}{sep}…{sep}{}", parts[..head].join(sep), parts[parts.len() - tail..].join(sep));
    let (mut head, mut tail) = (1, 1);
    // (An absolute path's first part is empty: its first folder comes with it.)
    if parts[0].is_empty() && parts.len() > 3 && shown(2, 1).chars().count() <= most {
        head = 2;
    }
    let mut grow_tail = true;
    loop {
        let (next_head, next_tail) = if grow_tail { (head, tail + 1) } else { (head + 1, tail) };
        let fits = next_head + next_tail < parts.len() && shown(next_head, next_tail).chars().count() <= most;
        if fits {
            (head, tail) = (next_head, next_tail);
        } else {
            let (other_head, other_tail) = if grow_tail { (head + 1, tail) } else { (head, tail + 1) };
            if other_head + other_tail >= parts.len() || shown(other_head, other_tail).chars().count() > most {
                break;
            }
            (head, tail) = (other_head, other_tail);
        }
        grow_tail = !grow_tail;
    }
    let cut = shown(head, tail);
    if cut.chars().count() < path.chars().count() { cut } else { path.to_owned() }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Look {
    /// A quiet caption under or beside a name.
    #[default]
    Quiet,
    /// Fainter still, beside a file's name in a list.
    Faint,
    /// The place itself as a heading (a folder picker's current folder).
    Strong,
}

/// A path on one line: cut in its middle by [`middle_cut`] to `most` characters (48 unless said),
/// and truncated at its end should it still not fit its room.
#[derive(IntoElement)]
pub struct PathLine {
    path: SharedString,
    most: usize,
    look: Look,
    color: Option<Hsla>,
    hover: Option<(SharedString, Hsla)>,
    selector: Option<SharedString>,
}

impl PathLine {
    pub fn new(path: impl Into<SharedString>) -> Self {
        Self { path: path.into(), most: 48, look: Look::Quiet, color: None, hover: None, selector: None }
    }

    /// The most characters shown.
    pub fn most(mut self, most: usize) -> Self {
        self.most = most;
        self
    }

    pub fn faint(mut self) -> Self {
        self.look = Look::Faint;
        self
    }

    pub fn strong(mut self) -> Self {
        self.look = Look::Strong;
        self
    }

    /// Words in a colour the screen picks from the theme (a card's own text colour).
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// Its words in `color` while the pointer is over the row `group` names.
    pub fn group_hover(mut self, group: impl Into<SharedString>, color: Hsla) -> Self {
        self.hover = Some((group.into(), color));
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }
}

impl RenderOnce for PathLine {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (size, color) = match self.look {
            Look::Quiet => (TypeSize::Caption, c.text_muted),
            Look::Faint => (TypeSize::Caption, c.text_faint),
            Look::Strong => (TypeSize::Small, c.text),
        };
        let mut line = div().min_w_0().truncate().text_ui(size).text_color(self.color.unwrap_or(color));
        if self.look == Look::Strong {
            line = line.medium();
        }
        if let Some((group, color)) = self.hover {
            line = line.group_hover(group, move |s| s.text_color(color));
        }
        if let Some(selector) = self.selector {
            line = line.debug_selector(move || selector.to_string());
        }
        line.child(middle_cut(&self.path, self.most))
    }
}

#[cfg(test)]
mod tests {
    use super::middle_cut;

    #[test]
    fn a_long_folder_is_cut_in_its_middle_at_its_folders_edges() {
        let folder = "/private/var/folders/x7/k2m9q4h81n_5d0rlw3c6tj8g0000gn/T/run.kuvo.code/agents/mc4-work";
        assert_eq!(middle_cut(folder, 48), "/private/var/…/T/run.kuvo.code/agents/mc4-work");
        assert_eq!(middle_cut("/Users/sam/Projects/website", 48), "/Users/sam/Projects/website");
        assert_eq!(middle_cut("/a/very-long-folder-name-that-is-its-own-name-and-more", 20), "/a/very-long-folder-name-that-is-its-own-name-and-more");
        assert_eq!(middle_cut(r"C:\Users\sam\AppData\Local\Temp\run.kuvo.code\agents\mc4-work", 40), r"C:\Users\…\run.kuvo.code\agents\mc4-work");
    }

    #[test]
    fn a_long_name_keeps_its_start_and_its_ending() {
        // (A tile's name: its extension and the characters before it stay.)
        assert_eq!(middle_cut("Pasted Image 2026-11-30 at 15.02.46.png", 14), "Pasted….46.png");
        assert_eq!(middle_cut("crash-1130.log", 14), "crash-1130.log");
        assert_eq!(middle_cut("short.png", 14), "short.png");
        // (A work bar's file: a third of what's shown, up to eleven, is its end.)
        assert_eq!(middle_cut("quarterly-report-final-draft-version-7.md", 34), "quarterly-report-final…ersion-7.md");
        assert_eq!(middle_cut("build-output-summary", 15), "build-out…mmary");
        // (Too little room to say both ends: whole.)
        assert_eq!(middle_cut("a-very-long-name", 8), "a-very-long-name");
    }
}

/// A name on one line said as "first · rest" ("Ultra · sam@example.com"), where its first part
/// gives way before the rest: what tells two apart (a login) is kept. The first part is shown
/// whole or not at all (never "U…"); the rest is cut at its end only once it alone doesn't fit. It
/// takes its colour and weight from where it's put; a name without " · " is cut at its end.
#[derive(IntoElement)]
pub struct EndKept {
    text: SharedString,
    size: TypeSize,
    first_selector: Option<SharedString>,
    rest_selector: Option<SharedString>,
}

impl EndKept {
    /// In caption type unless [`EndKept::size`] says.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), size: TypeSize::Caption, first_selector: None, rest_selector: None }
    }

    pub fn size(mut self, size: TypeSize) -> Self {
        self.size = size;
        self
    }

    /// The debug selector of its first part with its " · ", for a test that measures it.
    pub fn first_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.first_selector = Some(selector.into());
        self
    }

    /// The debug selector of what follows its first part.
    pub fn rest_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.rest_selector = Some(selector.into());
        self
    }
}

impl RenderOnce for EndKept {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let line = div().min_w_0().text_ui(self.size);
        let Some((first, rest)) = self.text.split_once(" · ") else {
            return line.truncate().child(self.text.clone());
        };
        let (first_selector, rest_selector) = (self.first_selector, self.rest_selector);
        // (One line tall, its parts in a wrapping row drawn right to left from its left edge: the
        // rest comes first, so where both don't fit the first part wraps onto a line out of sight,
        // whole; the rest, alone, shrinks and is cut.)
        line.flex()
            .flex_row_reverse()
            .flex_wrap()
            .justify_start()
            .h(self.size.line_height())
            .overflow_hidden()
            .whitespace_nowrap()
            .child(div().min_w_0().flex_shrink(1.).truncate().when_some(rest_selector, |d, selector| d.debug_selector(move || selector.to_string())).child(rest.to_owned()))
            .child(div().flex_none().when_some(first_selector, |d, selector| d.debug_selector(move || selector.to_string())).child(format!("{first}\u{a0}·\u{a0}")))
    }
}
