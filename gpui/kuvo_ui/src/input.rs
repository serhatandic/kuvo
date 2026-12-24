//! Text inputs: the one frame every text field is drawn in, and the search field.
//!
//! - [`TextInput`]: a [`TextField`] in its frame, with what goes before it (an icon), after it (a
//!   unit, a spinner, a button) and its error under it. One line (32 px) or many.
//! - [`SearchField`]: a text input that looks for something, with the search mark before it and
//!   a clear button once there's something in it. Framed (a page's or a sheet's search), or
//!   [`SearchField::bare`] at the top of a popover or a picker, with a line under it, or
//!   [`SearchField::page`], a page's one field that also takes a pasted link.
//!
//! Their states, read from the field: empty (its placeholder, faint), typed in, focused (the
//! accent edge and ring), off (`set_disabled`: sunk, its words faint, no caret), read-only
//! (`set_read_only`: sunk, its words as they are, selectable and copied but not changed), and an
//! error (`set_error`: the red edge, and what's wrong under the frame).
//!
//! The field inside is made with [`TextField::in_frame`], so it draws no frame of its own and
//! leaves its error to this one. A field that isn't in a frame (`TextField::new` alone) draws the
//! same frame itself.
//!
//! (Sizes and states follow the usual input field: 32 px tall with 12 px either side, a leading
//! icon at the small size and muted, the border taking the focus colour, the error's words under
//! it. Kuvo's fill is the card's and its edge the strong border, as Settings has them, and the
//! focus also gets the ring every focused control here has.)

use gpui::{
    AnyElement, App, Div, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    answer::AnswerLine,
    button::{Button, ButtonSize},
    icon::{Icon, IconName, IconSize},
    notice::{Notice, Tone},
    small::spinner,
    text_field::TextField,
    theme::{ActiveTheme, MONO_FONT, StyledType, TypeSize, radius, scaled, space},
};

/// What the frame shows of its field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameState {
    pub focused: bool,
    pub error: bool,
    pub disabled: bool,
    pub read_only: bool,
}

impl FrameState {
    fn of(field: &Entity<TextField>, window: &Window, cx: &App) -> Self {
        let f = field.read(cx);
        FrameState { focused: f.focus_handle(cx).contains_focused(window, cx), error: f.error().is_some(), disabled: f.is_disabled(), read_only: f.is_read_only() }
    }
}

/// A single-line frame's height.
pub const FIELD_HEIGHT: Pixels = px(32.);

/// The frame's edge, fill and ring for its state: one look for every field. The caller sets its
/// height and how its insides line up.
pub(crate) fn frame_look(d: Div, state: FrameState, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let sunk = state.disabled || state.read_only;
    let edge = if state.error {
        c.danger
    } else if state.focused && !state.disabled {
        c.accent
    } else if sunk {
        c.border
    } else {
        c.border_strong
    };
    let d = d.px(space::S3).rounded(radius::NAV).border_1().border_color(edge).bg(if sunk { c.sunken } else { c.card });
    if state.focused && !state.disabled {
        let ring = if state.error { c.danger.opacity(0.3) } else { c.focus_ring };
        d.shadow(crate::button::focus_ring(ring))
    } else {
        d
    }
}

/// A field drawing its own frame (no `TextInput` around it): the look above, its height from its
/// padding around its line.
pub(crate) fn frame(d: Div, state: FrameState, multi: bool, cx: &App) -> Div {
    // (One line of body text is 20 px: 5 px above and below and the edge make 32.)
    frame_look(d, state, cx).py(if multi { space::S2 } else { px(5.) })
}

/// A text field in its frame.
#[derive(IntoElement)]
pub struct TextInput {
    selector: Option<SharedString>,
    field: Entity<TextField>,
    leading: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    unit: Option<SharedString>,
    busy: Option<SharedString>,
    multi_line: Option<usize>,
    width: Option<Pixels>,
    min_height: Option<Pixels>,
    mono: bool,
    tight_end: bool,
    error_shown: bool,
    leaves_on_press_outside: bool,
    invalid: bool,
    line: Option<AnswerLine>,
    grows: bool,
}

impl TextInput {
    pub fn new(field: &Entity<TextField>) -> Self {
        Self {
            selector: None,
            field: field.clone(),
            leading: None,
            trailing: Vec::new(),
            unit: None,
            busy: None,
            multi_line: None,
            width: None,
            min_height: None,
            mono: false,
            tight_end: false,
            error_shown: true,
            leaves_on_press_outside: false,
            invalid: false,
            line: None,
            grows: false,
        }
    }

    /// The debug selector tests find its frame by.
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// An icon before the words (faint, at the nav size).
    pub fn icon(self, icon: IconName, cx: &App) -> Self {
        let color = cx.theme().colors.text_faint;
        self.leading(Icon::new(icon).size(IconSize::Nav).color(color))
    }

    /// Before the words: an icon, a mark.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// After the words, inside the frame: a small button (a folder to choose, common values).
    /// Its end then sits closer to the edge, so the button lines up with the frame.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self.tight_end = true;
        self
    }

    /// The unit its number is in, after it (seconds, MB).
    pub fn unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    /// A change on its way: a spinner at its end, found by tests as `id`.
    pub fn busy(mut self, id: impl Into<SharedString>) -> Self {
        self.busy = Some(id.into());
        self
    }

    /// Many lines: at least `min` tall, its icon and end at the top.
    pub fn multi_line(mut self, min: usize) -> Self {
        self.multi_line = Some(min.max(1));
        self
    }

    /// It starts at one line and takes more as they're written: its words keep off its edges, and
    /// what's beside them stays at their middle.
    pub fn grows(mut self) -> Self {
        self.grows = true;
        self
    }

    /// Its own width; it takes its parent's otherwise.
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// At least this tall (a bigger field on its own, a sheet's title).
    pub fn min_height(mut self, height: Pixels) -> Self {
        self.min_height = Some(height);
        self
    }

    /// Set in the monospaced face (a key, a command).
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Its edge red, for something wrong its asker says elsewhere (two passwords that differ).
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// The line held under it: what to type, then what came of it, in the same place. Its edge is
    /// red only where that says what was typed has to change. In place of the field's own error.
    pub fn line(mut self, line: AnswerLine) -> Self {
        self.invalid |= line.is_wrong();
        self.line = Some(line);
        self.error_shown = false;
        self
    }

    /// A press anywhere outside it takes the focus away (a setting saved when it's left).
    pub fn leaves_on_press_outside(mut self) -> Self {
        self.leaves_on_press_outside = true;
        self
    }

    /// The asker shows the field's error itself (beside other words): only the red edge here.
    pub fn error_shown_elsewhere(mut self) -> Self {
        self.error_shown = false;
        self
    }
}

impl RenderOnce for TextInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let mut state = FrameState::of(&self.field, window, cx);
        state.error |= self.invalid;
        let error = self.field.read(cx).error().cloned().filter(|_| self.error_shown);
        let focus: FocusHandle = self.field.focus_handle(cx);
        let multi = self.multi_line;
        let line = TypeSize::Body.line_height();
        let min_height = self.min_height.unwrap_or(match multi {
            // (Its lines, and 8 px above and below them: 56 px for two.)
            Some(lines) => line * lines as f32 + space::S2 * 2.,
            None => scaled(FIELD_HEIGHT),
        });
        let selector = self.selector;
        let framed = frame_look(div(), state, cx)
            .when_some(selector, |d, selector| d.debug_selector(move || selector.to_string()))
            .id(gpui::ElementId::NamedInteger("text-input".into(), self.field.entity_id().as_u64()))
            .flex()
            .gap(space::S2)
            .min_h(min_height)
            .map(|d| match self.width {
                Some(width) => d.w(width).flex_none(),
                None => d.w_full(),
            })
            .when(multi.is_some(), |d| d.py(space::S2).items_start())
            .when(multi.is_none(), |d| d.items_center())
            .when(self.grows, |d| d.py(space::S1_5))
            .when(self.tight_end, |d| d.pr(if self.grows { space::S1_5 } else { space::S1 }))
            .when(self.mono, |d| d.font_family(MONO_FONT))
            // (A press anywhere in the frame, past the words, puts the caret in them.)
            .when(!state.disabled, |d| d.cursor_text())
            .on_click({
                let focus = focus.clone();
                move |_, window, cx| window.focus(&focus, cx)
            })
            // (A press outside leaves it, where its owner saves on the blur.)
            .when(self.leaves_on_press_outside, |d| {
                d.on_mouse_down_out(move |_, window, cx| {
                    if focus.is_focused(window) {
                        window.blur(cx)
                    }
                })
            })
            .children(self.leading.map(|leading| div().flex_none().when(multi.is_some(), |d| d.pt(px(2.))).child(leading)))
            .child(div().flex_1().min_w_0().child(self.field))
            .children(self.unit.map(|unit| div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(unit)))
            .children(self.busy.map(|id| div().flex_none().child(spinner(id, IconSize::Nav, c.text_muted))))
            .children(self.trailing);
        if let Some(line) = self.line {
            return div()
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .map(|d| match self.width {
                    Some(width) => d.w(width),
                    None => d.w_full(),
                })
                .child(framed)
                .child(line)
                .into_any_element();
        }
        match error {
            None => framed.into_any_element(),
            Some(error) => div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .map(|d| match self.width {
                    Some(width) => d.w(width),
                    None => d.w_full(),
                })
                .child(framed)
                .child(Notice::said("field-error", Tone::Error, error))
                .into_any_element(),
        }
    }
}

/// Where a search field sits, and so how it looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchStyle {
    /// Framed, as a text field: a page's or a sheet's search (32 px).
    #[default]
    Framed,
    /// No frame, a line under it: the top of a popover, a picker or a panel (36 px).
    Bare,
    /// Filled with the element's tint, a quiet edge: atop a sidebar's or a page's list (32 px).
    Filled,
    /// A page's one field, which searches and takes a link: sunk and taller (40 px).
    Page,
}

/// A link this long shows both its ends in a page's field while the caret isn't in it.
const BOTH_ENDS_FROM: usize = 40;
/// How much of its end always shows: what the link is for is mostly there.
const LINK_END: usize = 26;

/// A link's words in two, the end one always shown whole: none where it's short, or isn't one.
fn both_ends(text: &str) -> Option<(SharedString, SharedString)> {
    let text = text.trim();
    let count = text.chars().count();
    if count < BOTH_ENDS_FROM || text.chars().any(char::is_whitespace) {
        return None;
    }
    let (at, _) = text.char_indices().nth(count - LINK_END)?;
    Some((text[..at].to_owned().into(), text[at..].to_owned().into()))
}

/// A field that looks for something: the search mark, the field, and a clear button once
/// something's typed. Escape and Return stay its owner's (they differ by place).
#[derive(IntoElement)]
pub struct SearchField {
    id: SharedString,
    field: Entity<TextField>,
    style: SearchStyle,
    on_clear: Option<std::rc::Rc<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>>,
    trailing: Vec<AnyElement>,
    busy: bool,
    width: Option<Pixels>,
    dense: bool,
    accented: bool,
    header: bool,
    roomy: bool,
    mark: IconName,
}

impl SearchField {
    /// A search found by tests as `id` (its clear button as `{id}-clear`).
    pub fn new(id: impl Into<SharedString>, field: &Entity<TextField>) -> Self {
        Self { id: id.into(), field: field.clone(), style: SearchStyle::Framed, on_clear: None, trailing: Vec::new(), busy: false, width: None, dense: false, accented: false, header: false, roomy: false, mark: IconName::Search }
    }

    /// At the top of a popover, a picker or a panel: no frame, a line under it.
    pub fn bare(mut self) -> Self {
        self.style = SearchStyle::Bare;
        self
    }

    /// Atop a sidebar's or a page's list: filled, a quiet edge.
    pub fn filled(mut self) -> Self {
        self.style = SearchStyle::Filled;
        self
    }

    /// A page's one field, at its top: it searches, and takes a pasted link or a folder. A long
    /// link shows both its ends while the caret isn't in it, and a search on its way turns in
    /// place of its mark, so it can still be cleared.
    pub fn page(mut self) -> Self {
        self.style = SearchStyle::Page;
        self
    }

    /// Before the words, in place of the glass: what they turned out to be (a page's field).
    pub fn mark(mut self, mark: IconName) -> Self {
        self.mark = mark;
        self
    }

    pub fn style(mut self, style: SearchStyle) -> Self {
        self.style = style;
        self
    }

    /// Shows a clear button while something's typed; it empties the field, and then this runs.
    pub fn on_clear(mut self, clear: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_clear = Some(std::rc::Rc::new(clear));
        self
    }

    /// After the field: a filter, a count, a button.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self
    }

    /// A search is on its way: a spinner where the clear button goes.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// Smaller, in a small popover or a narrow panel: 28 px, its mark smaller.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }

    /// Bare, atop a picker whose columns have headers beside it: as tall as they are
    /// ([`crate::picker::PICKER_HEADER`]), so its line and theirs are one.
    pub fn header(mut self) -> Self {
        self.header = true;
        self
    }

    /// Bare, atop the window's one search ([`crate::PickerList::roomy`]): 48 px, larger words.
    pub fn roomy(mut self) -> Self {
        self.roomy = true;
        self.bare()
    }

    /// Bare: its line in the accent, for a search that now reaches further than what's shown
    /// (every provider's models rather than one's).
    pub fn accented(mut self, accented: bool) -> Self {
        self.accented = accented;
        self
    }
}

impl RenderOnce for SearchField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id;
        let typed = !self.field.read(cx).text().is_empty();
        let page = self.style == SearchStyle::Page;
        let end: Option<AnyElement> = if self.busy && !page {
            Some(div().flex_none().child(spinner(SharedString::from(format!("{id}-busy")), IconSize::Nav, c.text_muted)).into_any_element())
        } else {
            self.on_clear.filter(|_| typed).map(|clear| {
                let field = self.field.clone();
                Button::icon_only(SharedString::from(format!("{id}-clear")), IconName::Close, "Clear")
                    .ghost()
                    .size(ButtonSize::Small)
                    .on_click(move |event, window, cx| {
                        field.update(cx, |field, cx| field.set_text("", cx));
                        let focus = field.focus_handle(cx);
                        window.focus(&focus, cx);
                        clear(event, window, cx);
                    })
                    .into_any_element()
            })
        };
        match self.style {
            SearchStyle::Framed => {
                let mut input = TextInput::new(&self.field).selector(id).icon(IconName::Search, cx);
                if let Some(width) = self.width {
                    input = input.width(width);
                }
                if let Some(end) = end {
                    input = input.trailing(end);
                }
                for trailing in self.trailing {
                    input = input.trailing(trailing);
                }
                input.into_any_element()
            }
            SearchStyle::Page => {
                let focus = self.field.focus_handle(cx);
                let state = FrameState::of(&self.field, window, cx);
                let ends = both_ends(self.field.read(cx).text()).filter(|_| !state.focused && !focus.is_focused(window));
                let selector = id.to_string();
                let mark = if self.busy {
                    spinner(SharedString::from(format!("{id}-busy")), IconSize::Nav, c.text_muted).into_any_element()
                } else {
                    Icon::new(self.mark).size(IconSize::Nav).color(c.text_faint).into_any_element()
                };
                let words = match ends {
                    Some((start, tail)) => {
                        let ends = format!("{id}-ends");
                        div()
                            .debug_selector(move || ends)
                            .flex()
                            .text_ui(TypeSize::Body)
                            .text_color(c.text)
                            .child(div().min_w_0().truncate().child(start))
                            .child(div().flex_none().child(tail))
                            .into_any_element()
                    }
                    None => self.field.into_any_element(),
                };
                frame_look(div(), state, cx)
                    .when(!state.focused, |d| d.border_color(c.border))
                    .bg(c.sunken)
                    .id(gpui::ElementId::Name(id))
                    .debug_selector(move || selector)
                    .map(|d| match self.width {
                        Some(width) => d.w(width).flex_none(),
                        None => d.w_full(),
                    })
                    .h(scaled(px(40.)))
                    .pr(space::S1_5)
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .cursor_text()
                    .on_click(move |_, window, cx| window.focus(&focus, cx))
                    .child(div().flex_none().child(mark))
                    .child(div().flex_1().min_w_0().child(words))
                    .children(end)
                    .children(self.trailing)
                    .into_any_element()
            }
            SearchStyle::Bare | SearchStyle::Filled => {
                let focus = self.field.focus_handle(cx);
                let _ = window;
                let bare = self.style == SearchStyle::Bare;
                let (dense, roomy) = (self.dense, self.roomy);
                let selector = id.clone();
                let field = div()
                    .id(gpui::ElementId::Name(id.clone()))
                    .debug_selector(move || selector.to_string())
                    .flex()
                    .flex_none()
                    .items_center()
                    .map(|d| match self.width {
                        Some(width) => d.w(width),
                        None => d.w_full(),
                    })
                    .when(bare && !roomy, |d| d.gap(space::S2).pl(if dense { space::S2 } else { space::S3 }).pr(space::S2))
                    .when(roomy, |d| d.gap(px(10.)).px(space::S4).text_ui(TypeSize::Body))
                    .when(bare && !self.header, |d| d.border_b_1().border_color(if self.accented { c.accent } else { c.border }))
                    .when(!bare, |d| d.gap(space::S1_5).pl(space::S2).pr(space::S1).rounded(radius::NAV).bg(c.element).border_1().border_color(c.border))
                    .when(self.header, |d| d.h_full())
                    .when(!self.header, |d| d.h(scaled(px(match (bare, dense) {
                        _ if roomy => f32::from(crate::picker::ROOMY_SEARCH),
                        (_, true) => 28.,
                        (true, false) => 36.,
                        (false, false) => 32.,
                    }))))
                    .cursor_text()
                    .on_click(move |_, window, cx| window.focus(&focus, cx))
                    .child(Icon::new(IconName::Search).size(if dense { IconSize::XSmall } else { IconSize::Nav }).color(c.text_faint))
                    .child(div().flex_1().min_w_0().child(self.field))
                    .children(end)
                    .children(self.trailing);
                if self.header {
                    crate::picker::picker_header(&id, field, self.accented).into_any_element()
                } else {
                    field.into_any_element()
                }
            }
        }
    }
}

#[cfg(test)]
mod search_tests {
    use super::both_ends;

    #[test]
    fn a_long_link_keeps_its_end_and_other_words_stay_whole() {
        let (start, end) = both_ends("https://github.com/acme/agent-skills/tree/main/skills/pr-checklist").expect("both ends");
        assert_eq!(end.as_ref(), "e/main/skills/pr-checklist");
        assert_eq!(format!("{start}{end}"), "https://github.com/acme/agent-skills/tree/main/skills/pr-checklist");
        assert!(both_ends("github.com/acme/skills").is_none());
        assert!(both_ends("something that helps me write better release notes").is_none());
    }
}
