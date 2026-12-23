//! Markdown is a presentation of the same field. Its source keeps every byte, including
//! delimiters, so offsets for the caret, marked text, links and selections stay valid.

use gpui::{FontStyle, Hsla, ScrollHandle, TextRun};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use super::*;
use crate::{Button, ButtonSize, markdown::Markdown, theme::{Colors, MEDIUM, MONO_FONT, TextRole, TypeSize}};

#[derive(Default)]
pub(super) struct Editor {
    preview: bool,
    /// Its words are read somewhere else, so it has no Preview of its own.
    source_only: bool,
    scroll: ScrollHandle,
}

impl Editor {
    /// Ready to write again, in the same form.
    pub(super) fn emptied(&self) -> Self {
        Self { source_only: self.source_only, ..Self::default() }
    }
}

impl TextField {
    /// Show Markdown source and a Preview toggle on a multi-line field.
    pub fn markdown(mut self) -> Self {
        self.markdown = Some(Editor::default());
        self
    }

    /// The same without the toggle: for words that are read where they're edited, before and after.
    pub fn markdown_source(mut self) -> Self {
        self.markdown = Some(Editor { source_only: true, ..Editor::default() });
        self
    }

    /// A file editor may switch between Markdown and other files.
    pub fn set_markdown(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled != self.markdown.is_some() {
            self.markdown = enabled.then(Editor::default);
            cx.notify();
        }
    }

    pub fn previewing(&self) -> bool {
        !self.masked && self.markdown.as_ref().is_some_and(|editor| editor.preview)
    }

    pub fn set_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.markdown && preview != editor.preview {
            editor.preview = preview;
            cx.notify();
        }
    }

    pub(super) fn display_kind(&self, cx: &App) -> FieldType {
        let mut kind = self.kind;
        if self.markdown.is_some() && !self.masked && !self.content.is_empty() {
            kind.ink = Some(Ink::new(&cx.theme().colors));
            kind.mono = false;
        }
        kind
    }

    pub(super) fn height_limit(&self) -> Option<(Pixels, bool)> {
        self.editor_height.map(|(height, fill)| {
            let bar = if self.markdown.as_ref().is_some_and(|editor| !editor.source_only) { ButtonSize::Small.height() + space::S1 } else { px(0.) };
            (height - bar, fill)
        })
    }

    pub(super) fn markdown_field(&self, source: gpui::Div, editor: &Editor, cx: &Context<Self>) -> gpui::Div {
        use gpui::{StatefulInteractiveElement as _, prelude::FluentBuilder as _};
        let preview = editor.preview;
        let button = Button::new(if preview { "markdown-write" } else { "markdown-preview" }, if preview { "Write" } else { "Preview" })
            .ghost().size(ButtonSize::Small).keeps_focus().disabled(self.disabled)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_preview(!preview, cx);
                window.focus(&this.focus, cx);
                cx.stop_propagation();
            }));
        let content = if preview {
            let line = TypeSize::Body.line_height();
            let (min, max) = self.lines.unwrap_or((1, 1));
            let (limit, fill) = self.height_limit().unwrap_or((line * max as f32, false));
            let max = limit.max(line);
            let min = if fill { max } else { (line * min as f32).min(max) };
            let scroll = editor.scroll.clone();
            // Track the offset ourselves so the outer page gets only events past either edge.
            div().id("markdown-rendered").debug_selector(|| "markdown-rendered".into())
                .key_context(CONTEXT).track_focus(&self.focus)
                .on_action(cx.listener(Self::cancel))
                .w_full().min_h(min).max_h(max).overflow_hidden().track_scroll(&scroll)
                .on_scroll(cx.listener(move |_, event: &ScrollEvent, _, cx| {
                    let offset = scroll.offset();
                    let y = (offset.y + event.delta.pixel_delta(line).y).clamp(-scroll.max_offset().y, px(0.));
                    if y != offset.y {
                        scroll.set_offset(point(offset.x, y));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(Markdown::new("markdown-content", &self.content).wrap_code())
                .into_any_element()
        } else {
            source.child(TextElement { field: cx.entity() }).into_any_element()
        };
        // A short reply can be only one line high. The space beside Preview and the
        // gap above it still belong to the field, including when it has no outer frame.
        let field = div().flex().flex_col().w_full().gap(space::S1);
        let field = if preview || self.disabled { field } else {
            field.cursor_text().on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                if !window.default_prevented() {
                    window.focus(&this.focus, cx);
                    window.prevent_default();
                }
            }))
        };
        field.child(content)
            .when(!editor.source_only, |d| d.child(div().flex().justify_end().child(button)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ink {
    emphasis: Hsla,
    marker: Hsla,
    link: Hsla,
    code: Hsla,
}

impl Ink {
    fn new(c: &Colors) -> Self {
        Self { emphasis: c.syntax.type_name, marker: c.syntax.keyword, link: c.accent_text, code: c.syntax.string }
    }
}

#[derive(Clone, Copy, Default)]
struct Face {
    /// Its level, from 1.
    heading: Option<u8>,
    strong: bool,
    emphasis: bool,
    code: bool,
    link: bool,
    marker: bool,
}

/// The parser reports nested source ranges in document order. At each boundary keep the
/// enclosing styles too, so a link can be italic and a heading can contain inline code.
fn changes(text: &str) -> Vec<(usize, Face)> {
    let mut changes = vec![(0, Face::default())];
    let mut stack = Vec::new();
    let mut face = Face::default();
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                let mut next = face;
                match tag {
                    Tag::Heading { level, .. } => next.heading = Some(level as u8),
                    Tag::Strong => next.strong = true,
                    Tag::Emphasis => next.emphasis = true,
                    Tag::Link { .. } | Tag::Image { .. } => next.link = true,
                    Tag::CodeBlock(_) => next.code = true,
                    Tag::Item => {
                        let len = text[range.clone()].split_whitespace().next().map_or(0, str::len);
                        changes.push((range.start, Face { marker: true, ..face }));
                        changes.push((range.start + len, face));
                        continue;
                    }
                    _ => continue,
                }
                changes.push((range.start, next));
                stack.push(face);
                face = next;
            }
            Event::End(TagEnd::Heading(_) | TagEnd::Strong | TagEnd::Emphasis | TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                face = stack.pop().unwrap_or_default();
                changes.push((range.end, face));
            }
            Event::Code(_) | Event::TaskListMarker(_) => {
                let code = matches!(event, Event::Code(_));
                changes.push((range.start, Face { code, marker: !code, ..face }));
                changes.push((range.end, face));
            }
            _ => {}
        }
    }
    changes
}

/// Split the field's existing runs at style changes and newlines. GPUI takes one type size
/// per paragraph, and a heading has the size and the colour it has when read. A run's underline (IME or a linked queue reference) survives the split.
pub(super) fn paragraphs(text: &str, runs: Vec<TextRun>, ink: Ink, body: TypeSize, mut draw: impl FnMut(&str, Pixels, &[TextRun])) {
    let changes = changes(text);
    let mut styles = changes.into_iter().peekable();
    let mut base = runs.into_iter();
    let mut run = base.next().unwrap_or_default();
    let mut end = run.len;
    let mut face = Face::default();
    let mut at = 0;
    let mut styled = Vec::new();
    for line in text.split('\n') {
        let mut size = body.size();
        let stop = at + line.len();
        styled.clear();
        while at < stop {
            while end <= at {
                let Some(next) = base.next() else { return };
                run = next;
                end += run.len;
            }
            while let Some((_, next)) = styles.next_if(|(offset, _)| *offset <= at) {
                face = next;
            }
            let until = end.min(stop).min(styles.peek().map_or(stop, |(pos, _)| *pos));
            let mut part = TextRun { len: until - at, ..run.clone() };
            match face.heading {
                Some(1) => size = TextRole::ReadingTitle.size(),
                Some(2) => size = TextRole::ReadingHeading.size(),
                _ => {}
            }
            if face.strong || face.heading.is_some() || face.marker {
                part.font.weight = MEDIUM;
            }
            if face.emphasis {
                part.font.style = FontStyle::Italic;
            }
            if face.code {
                part.font.family = MONO_FONT.into();
                part.color = ink.code;
            } else if face.link {
                part.color = ink.link;
            } else if face.marker || face.strong {
                part.color = ink.marker;
            } else if face.emphasis {
                part.color = ink.emphasis;
            }
            styled.push(part);
            at = until;
        }
        draw(line, size, &styled);
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, Entity, Modifiers, ScrollDelta, TestAppContext, VisualTestContext};

    #[test]
    fn source_runs_keep_the_markup_and_style_nested_words_in_both_themes() {
        let text = "# Déploy\n## Steps\n### Later\n- **bold** *italics* [*docs*](url) `code`\n\n1. check\n\n```rs\n**literal**\n```\nplain";
        for look in [crate::Appearance::Light, crate::Appearance::Dark] {
            let colors = crate::Theme::new(look).colors;
            let runs = crate::markdown::plain_runs(text, colors.text);
            let mut spans = Vec::new();
            paragraphs(text, runs, Ink::new(&colors), TypeSize::Body, |line, size, runs| {
                let mut at = 0;
                for run in runs {
                    spans.push((line[at..at + run.len].to_owned(), size, run.clone()));
                    at += run.len;
                }
                assert_eq!(at, line.len());
            });
            let span = |words: &str| spans.iter().find(|(s, _, _)| s == words).unwrap_or_else(|| panic!("missing {words} in {spans:?}"));
            for (heading, size) in [("# Déploy", 17.), ("## Steps", 15.), ("### Later", 14.)] {
                assert_eq!(span(heading).1, px(size), "as it's read");
                assert_eq!(span(heading).2.font.weight, MEDIUM);
                assert_eq!(span(heading).2.color, colors.text, "a heading isn't code");
            }
            assert_eq!(span("**bold**").2.font.weight, MEDIUM);
            assert_eq!(span("*italics*").2.font.style, FontStyle::Italic);
            for marker in ["-", "1."] {
                assert_eq!(span(marker).2.color, colors.syntax.keyword);
            }
            assert_eq!(span("*docs*").2.color, colors.accent_text);
            assert_eq!(span("*docs*").2.font.style, FontStyle::Italic);
            assert_eq!(span("](url)").2.color, colors.accent_text);
            for code in ["`code`", "```rs", "**literal**", "```"] {
                assert_eq!(span(code).2.color, colors.syntax.string);
                assert_eq!(span(code).2.font.family.as_ref(), MONO_FONT);
            }
            assert_eq!(span("plain").2.color, colors.text);
        }
    }

    struct Page {
        field: Entity<TextField>,
        scroll: ScrollHandle,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::StatefulInteractiveElement as _;
            div().id("page").h(px(250.)).overflow_y_scroll().track_scroll(&self.scroll)
                .child(self.field.clone()).child(div().h(px(700.)))
        }
    }

    fn scroll(cx: &mut VisualTestContext, position: Point<Pixels>, y: f32) {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(point(px(0.), px(y))), ..Default::default() });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}")).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn preview_keeps_the_selection_and_undo_of_an_input_method_edit(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::Theme::init(crate::Appearance::Light, cx);
            crate::bind_keys(cx);
        });
        let (field, cx) = cx.add_window_view(|_, cx| TextField::new(cx).multi_line(3, 6).markdown().submits_on_enter(false));
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        field.update(cx, |field, cx| field.set_text_at_start("# Plan\n**draft**", cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        assert_eq!(field.read_with(cx, |f, _| f.selection()), 7..7);
        field.update_in(cx, |f, window, cx| {
            f.replace_and_mark_text_in_range(Some(9..14), "にほん", None, window, cx);
            f.replace_text_in_range(None, "日本", window, cx);
            f.select_range(9..15, cx);
        });
        cx.run_until_parked();
        click(cx, "markdown-preview");
        assert!(cx.debug_bounds("markdown-rendered").is_some());
        click(cx, "markdown-write");
        field.read_with(cx, |f, _| {
            assert_eq!(f.text(), "# Plan\n**日本**");
            assert_eq!(f.selection(), 9..15);
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        assert_eq!(field.read_with(cx, |f, _| f.text().to_owned()), "# Plan\n**draft**");
    }

    #[gpui::test]
    fn source_and_preview_scroll_before_the_page_and_keep_their_positions(cx: &mut TestAppContext) {
        cx.update(|cx| crate::Theme::init(crate::Appearance::Dark, cx));
        let page = ScrollHandle::new();
        let text = "# Head\n\nSome *words*\n\n".repeat(24);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).multi_line(2, 5).markdown();
            field.set_text_at_start(text.clone(), cx);
            field
        });
        let (_, cx) = cx.add_window_view(|_, _| Page { field: field.clone(), scroll: page.clone() });
        cx.run_until_parked();
        let over = field.read_with(cx, |field, _| field.bounds.unwrap().center());
        scroll(cx, over, -45.);
        assert_eq!(page.offset().y, px(0.));
        click(cx, "markdown-preview");
        let preview = cx.debug_bounds("markdown-rendered").unwrap().center();
        scroll(cx, preview, -35.);
        assert_eq!(page.offset().y, px(0.));
        click(cx, "markdown-write");
        field.read_with(cx, |field, _| {
            assert_eq!(field.text(), text);
            assert_eq!(field.scroll, px(45.));
            assert_eq!(field.layout.as_ref().unwrap().tops[1], TextRole::ReadingTitle.line_height());
        });
        click(cx, "markdown-preview");
        assert_eq!(field.read_with(cx, |field, _| field.markdown.as_ref().unwrap().scroll.offset().y), px(-35.));
        scroll(cx, preview, 4000.);
        scroll(cx, preview, -4000.);
        assert_eq!(page.offset().y, px(0.));
        scroll(cx, preview, -10.);
        assert_eq!(page.offset().y, px(-10.));
        click(cx, "markdown-write");
        scroll(cx, over, -4000.);
        assert_eq!(page.offset().y, px(-10.));
        scroll(cx, over, -10.);
        assert_eq!(page.offset().y, px(-20.));
    }
}
