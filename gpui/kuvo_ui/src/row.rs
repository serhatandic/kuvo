//! Rows: the sidebar's navigation rows and the list rows of cards and pages.
//!
//! A row shows a wash under the pointer, a stronger one while pressed, and a filled
//! background when it's the one selected. Its trailing slot holds a count badge, a time, or
//! whatever the row needs; long labels end in an ellipsis rather than wrapping.

use std::rc::Rc;

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, FontWeight, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, RenderOnce, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder as _, px, relative,
};

use crate::{
    button::{Button, ButtonSize},
    icon::{Icon, IconName, IconSize},
    marks::Disclosure,
    theme::{
        APCA_BODY, APCA_FAINT, APCA_MUTED, ActiveTheme, StyledType, TextRole, TypeSize,
        ensure_minimum_contrast, radius, space,
    },
};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type HoverHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// How a row is shown without the pointer, for the gallery and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Hovered,
    Pressed,
}

/// A sidebar navigation row: a 14 px icon or leading element, a label, and a trailing slot.
#[derive(IntoElement)]
pub struct NavRow {
    id: ElementId,
    label: SharedString,
    icon: Option<IconName>,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    /// Shown only while the pointer is over the row (a "more" button, say).
    hover_trailing: Option<AnyElement>,
    selected: bool,
    /// Where the keyboard is, walking the list: its ring and a wash.
    cursor: bool,
    walked: bool,
    disabled: bool,
    muted: bool,
    indent: usize,
    shown: Option<RowState>,
    surface: Option<Hsla>,
    on_click: Option<ClickHandler>,
    on_hover: Option<HoverHandler>,
    /// A second line under the label (search's words around a match, what a session asks).
    detail: Option<(SharedString, usize)>,
    hovered: bool,
    inert: bool,
    tight_end: bool,
    fold: Option<Fold>,
    said: Option<SharedString>,
    unfolded: Option<bool>,
    strong: bool,
}

/// The arrow that folds what's under a row, in its leading mark's place ([`NavRow::fold`]).
struct Fold {
    open: bool,
    label: SharedString,
    tooltip: SharedString,
    on_click: ClickHandler,
}

impl NavRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            leading: None,
            trailing: None,
            hover_trailing: None,
            selected: false,
            cursor: false,
            walked: false,
            disabled: false,
            muted: false,
            indent: 0,
            shown: None,
            surface: None,
            on_click: None,
            on_hover: None,
            detail: None,
            hovered: false,
            inert: false,
            tight_end: false,
            fold: None,
            said: None,
            unfolded: None,
            strong: false,
        }
    }

    /// An arrow in the leading mark's place that folds and unfolds what's under the row, without
    /// opening the row: a small button's press area around it, and nothing beside it moves.
    /// `label` says what a press does ("Show 3 sub-sessions"), `tooltip` that and what the mark it
    /// covers means. Give it only while it shows: under the pointer or the keyboard, or where no
    /// mark rests.
    pub fn fold(mut self, open: bool, label: impl Into<SharedString>, tooltip: impl Into<SharedString>, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.fold = Some(Fold { open, label: label.into(), tooltip: tooltip.into(), on_click: Rc::new(on_click) });
        self
    }

    /// What a screen reader says after the row's label: what its marks, its time or its second line
    /// say to the eye ("Waiting on you, 5m").
    pub fn said(mut self, said: impl Into<SharedString>) -> Self {
        self.said = Some(said.into()).filter(|said: &SharedString| !said.is_empty());
        self
    }

    /// The row folds what's under it: whether that shows now, for a screen reader.
    pub fn unfolded(mut self, unfolded: bool) -> Self {
        self.unfolded = Some(unfolded);
        self
    }

    /// The label a step heavier: what the rows under it belong to (a folder).
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// A second line under the label, in the detail's colour, up to `lines` lines: the row grows
    /// to two (or more) lines and its leading mark sits by the first.
    pub fn detail(mut self, detail: impl Into<SharedString>, lines: usize) -> Self {
        self.detail = Some((detail.into(), lines.max(1)));
        self
    }

    /// Washed as under the pointer while something of the row's is open (its menu, a popover, its
    /// buttons), and still pressable.
    pub fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }

    /// Called as the pointer comes onto the row and leaves it.
    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    /// Shown as it is, but nothing opens from it (another computer's session while it's away).
    pub fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }

    /// Less room after its end, for buttons that bring their own (a row's hover actions).
    pub fn tight_end(mut self, tight: bool) -> Self {
        self.tight_end = tight;
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Anything in place of the icon: an avatar, a status dot.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    pub fn hover_trailing(mut self, element: impl IntoElement) -> Self {
        self.hover_trailing = Some(element.into_any_element());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draws the label in the second text level (read, finished, or less important rows).
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Nests the row under the one above it: its mark begins under that one's label, and each level
    /// further in goes one step on. Its wash stays as wide as the list.
    pub fn indent(mut self, level: usize) -> Self {
        self.indent = level;
        self
    }

    pub fn shown(mut self, state: RowState) -> Self {
        self.shown = Some(state);
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// A row of a list that arrows walk (Return opens it), and whether the keyboard is on it now:
    /// the list has the keyboard, so Tab passes its rows, and a screen reader says the one it's on.
    pub fn cursor(mut self, cursor: bool) -> Self {
        self.cursor = cursor;
        self.walked = true;
        self
    }

    /// The opaque surface the row sits on, used for draw-time contrast checks (defaults to the
    /// sidebar surface).
    pub fn surface(mut self, bg: Hsla) -> Self {
        self.surface = Some(bg);
        self
    }
}

/// How far in a row nested `level` deep begins.
fn nested_by(level: usize) -> Pixels {
    match level {
        0 => px(0.),
        level => IconSize::Nav.pixels() + space::S2 + space::S4 * (level - 1) as f32,
    }
}

/// The height of a navigation row: a 13 px label with room around it, and a target well over
/// 28 px.
pub const NAV_ROW_HEIGHT: Pixels = px(30.);

impl RenderOnce for NavRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (hover, pressed, selected_bg, accent) = (c.hover, c.pressed, c.selected, c.accent);
        let base = self.surface.unwrap_or(c.sidebar);
        let row_bg = if self.selected {
            Some(base.blend(selected_bg))
        } else if self.shown == Some(RowState::Pressed) {
            Some(base.blend(pressed))
        } else if self.cursor || self.hovered || self.shown == Some(RowState::Hovered) {
            Some(base.blend(hover))
        } else {
            None
        };
        let on_row = |fg: Hsla, min: f32| match row_bg {
            Some(bg) => ensure_minimum_contrast(fg, bg, min),
            None => fg,
        };
        let (raw_text, text_floor) = if self.disabled {
            (c.text_faint, APCA_FAINT)
        } else if self.selected || !self.muted {
            (c.text, APCA_BODY)
        } else {
            (c.text_muted, APCA_MUTED)
        };
        let text = on_row(raw_text, text_floor);
        let hover_text = ensure_minimum_contrast(raw_text, base.blend(hover), text_floor);
        let lift_hover = !self.disabled && !self.selected && !self.cursor && !self.hovered && self.shown.is_none() && hover_text != text;
        let detail_color = on_row(c.text_muted, APCA_MUTED);
        // Selected is told by the row's wash, not a heavier icon: its icon only steps up
        // (`icon_on`), never to the text's near-black.
        let icon_color = on_row(
            if self.disabled {
                c.text_faint
            } else if self.selected {
                c.icon_on
            } else {
                c.icon
            },
            APCA_FAINT,
        );
        let group: SharedString = format!("row-{:?}", self.id).into();

        let side = space::S2;
        let fold_id = SharedString::from(format!("{}-fold", self.id));
        let said: SharedString = match &self.said {
            Some(said) => format!("{}, {said}", self.label).into(),
            None => self.label.clone(),
        };
        let mut row = div()
            .id(self.id)
            .group(group.clone())
            .role(gpui::Role::Button)
            .aria_label(said)
            .aria_selected(self.selected)
            .when_some(self.unfolded, |r, unfolded| r.aria_expanded(unfolded))
            .when(self.cursor, |r| r.aria_active_descendant())
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(space::S2)
            .when(self.detail.is_none(), |r| r.h(NAV_ROW_HEIGHT))
            .when(self.detail.is_some(), |r| r.items_start().py(space::S1_5))
            .pl(side + nested_by(self.indent))
            .pr(if self.tight_end { space::S1 } else { side })
            .rounded(radius::NAV)
            .border_1()
            .border_color(gpui::transparent_black())
            .text_role(TextRole::RowLabel)
            .when(self.strong, |r| r.medium())
            .text_color(text)
            .when(lift_hover, |r| r.group_hover(group.clone(), move |s| s.text_color(hover_text)))
            .when(self.selected, |r| r.bg(selected_bg));
        if self.cursor {
            row = row.border_color(accent);
            if !self.selected {
                row = row.bg(hover);
            }
        }
        if self.hovered && !self.selected {
            row = row.bg(hover);
        }
        if let Some(handler) = self.on_hover {
            row = row.on_hover(move |hovered, window, cx| handler(hovered, window, cx));
        }
        match self.shown {
            Some(RowState::Hovered) => row = row.bg(hover),
            Some(RowState::Pressed) => row = row.bg(pressed),
            None => {}
        }
        if !self.disabled {
            row = row
                .cursor_pointer()
                .when(!self.walked, |row| row.tab_index(0))
                .when_selected_or(self.selected, selected_bg, hover)
                .when(!self.selected, |row| row.active(move |s| s.bg(pressed)))
                .focus_visible(move |s| s.border_color(accent).bg(hover));
            if self.inert {
                row = row.cursor_default();
            } else if let Some(handler) = self.on_click {
                row = row.on_click(move |event, window, cx| handler(event, window, cx));
            }
        }

        let fold = self.fold.map(|fold| {
            let press = fold.on_click;
            let button = Button::mark_only(fold_id, Disclosure::new(fold.open).color(icon_color), fold.tooltip)
                .size(ButtonSize::Small)
                .accessible_name(fold.label)
                .tab_stop(!self.walked || self.cursor)
                .keeps_focus()
                .on_click(move |event, window, cx| press(event, window, cx));
            // (Centred over the mark's place, wider than it: the label stays where it is. Its
            // presses are its own.)
            let over = (IconSize::Nav.pixels() - ButtonSize::Small.height()) / 2.;
            div()
                .relative()
                .size(IconSize::Nav.pixels())
                .child(
                    div()
                        .absolute()
                        .top(over)
                        .left(over)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(button),
                )
                .into_any_element()
        });
        let leading = match (fold.or(self.leading), self.icon) {
            (Some(element), _) => Some(element),
            (None, Some(icon)) => {
                Some(Icon::new(icon).size(IconSize::Nav).color(icon_color).into_any_element())
            }
            (None, None) => None,
        };

        // The end of the row: what it shows at rest, and what takes its place under the
        // pointer (the hover action sits over the resting content, so nothing shifts).
        let end = match (self.trailing, self.hover_trailing) {
            (None, None) => None,
            (Some(rest), None) => Some(div().flex().flex_none().items_center().child(rest)),
            (rest, Some(action)) => Some(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .min_w(px(24.))
                    .h_full()
                    .children(rest.map(|rest| {
                        div().flex().items_center().when(self.cursor, |d| d.opacity(0.)).group_hover(group.clone(), |s| s.opacity(0.)).child(rest)
                    }))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(-4.))
                            .flex()
                            .items_center()
                            .opacity(if self.cursor { 1. } else { 0. })
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .child(action),
                    ),
            ),
        };
        // Leading things narrower than an icon (status dots) are centred in an icon's width, so
        // every label in a list starts at the same place.
        let two_lines = self.detail.is_some();
        let leading = leading.map(|l| {
            div().flex().flex_none().justify_center().items_center().min_w(IconSize::Nav.pixels())
                .when(two_lines, |d| d.pt(px(5.))).child(l)
        });
        let words = match self.detail {
            None => div().flex_1().min_w_0().truncate().child(self.label),
            Some((detail, lines)) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(div().min_w_0().truncate().text_role(TextRole::RowTitle).child(self.label))
                .child(
                    div()
                        .min_w_0()
                        .text_role(TextRole::RowDetail)
                        .text_color(detail_color)
                        .when(lines == 1, |d| d.truncate())
                        .when(lines > 1, |d| d.line_clamp(lines).text_ellipsis())
                        .child(detail),
                ),
        };
        row.children(leading).child(words).children(end)
    }
}

/// A bot or a group chat in the sidebar: its face (or its members'), then its [`bot_lines`]. The
/// one row both have, so a list of them reads as one. `said` is what a screen reader says of it.
pub fn bot_row(selector: String, face: AnyElement, lines: Div, selected: bool, focus: &FocusHandle, said: String, cx: &App) -> Stateful<Div> {
    let c = &cx.theme().colors;
    pressed_with_a_face(selector, selected, focus, said, cx)
        .gap(space::S2)
        .px(space::S2)
        .py(space::S2)
        .mb(space::S0_5)
        .rounded(radius::NAV)
        .active({
            let pressed = c.pressed;
            move |row| row.bg(pressed)
        })
        .child(face)
        .child(lines)
}

/// What a row, a pinned face and a face in the narrow sidebar share: one press area, reached and
/// pressed with the keyboard too, and named for a screen reader.
fn pressed_with_a_face(selector: String, selected: bool, focus: &FocusHandle, said: String, cx: &App) -> Stateful<Div> {
    let c = &cx.theme().colors;
    let (hover, fill, ring) = (c.hover, c.selected, c.focus_ring);
    div()
        .id(SharedString::from(selector.clone()))
        .group(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .role(gpui::Role::Button)
        .aria_label(said)
        .aria_selected(selected)
        .track_focus(focus)
        .flex()
        .items_center()
        .cursor_pointer()
        .when(selected, |row| row.bg(fill))
        .hover(move |row| row.bg(if selected { fill } else { hover }))
        .focus_visible(move |row| row.shadow(crate::button::focus_ring(ring)))
}

/// A pinned face at its largest ([`PinnedFaces::face`]).
pub const PINNED_FACE: Pixels = px(68.);
/// A face in the narrow sidebar ([`narrow_face`]).
pub const NARROW_FACE: Pixels = px(32.);
/// The disc a face's mark sits in, cut out of its lower right corner.
const MARK_DISC: Pixels = px(18.);

/// A face with its mark at the lower right, on a disc of what's behind the face, so it's cut out of
/// it rather than laid over it.
/// `out`: how far the disc reaches past the face's own square. `on`: what it's pressed by.
fn marked_face(face: AnyElement, mark: Option<AnyElement>, out: Pixels, on: &str, selected: bool, cx: &App) -> Div {
    div().relative().flex_none().child(face).children(mark.map(|mark| face_mark(mark, on, selected, cx).absolute().right(-out).bottom(-out)))
}

/// How far the disc of a mark reaches past a [`PinnedFace`] `size` large, on each side.
pub fn pinned_mark_out(size: Pixels) -> Pixels {
    (MARK_DISC / 2. - size * 0.12).max(px(0.))
}

/// How far it reaches past a [`narrow_face`].
pub const NARROW_MARK_OUT: Pixels = px(3.);

/// A face's mark on its disc: for a face that's drawn over its row, its mark over that. `on`: the
/// group it's hovered and pressed with.
pub fn face_mark(mark: AnyElement, on: &str, selected: bool, cx: &App) -> Stateful<Div> {
    let c = &cx.theme().colors;
    let behind = if selected { c.sidebar.blend(c.selected) } else { c.sidebar };
    let (hover, pressed) = (if selected { behind } else { c.sidebar.blend(c.hover) }, c.sidebar.blend(c.pressed));
    let on = SharedString::from(on.to_owned());
    div()
        .id("mark")
        .size(MARK_DISC)
        .rounded(radius::PILL)
        .bg(behind)
        .group_hover(on.clone(), move |disc| disc.bg(hover))
        .group_active(on, move |disc| disc.bg(pressed))
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
}

/// A bot or a group chat pinned on top of the sidebar: its face with its mark, and its name under
/// it on up to two lines. Three stand side by side ([`PinnedFaces`]), every one the same height.
pub struct PinnedFace {
    pub selector: String,
    /// Drawn `size` large ([`PinnedFaces::face`]).
    pub face: AnyElement,
    pub size: Pixels,
    pub mark: Option<AnyElement>,
    pub name: String,
    /// Its computer, where another pinned one has the same name.
    pub beside: Option<String>,
    pub selected: bool,
    /// It can't be heard now: its name steps back.
    pub quiet: bool,
    /// How far something it's in has got (0 to 1), as a line along its lower edge.
    pub progress: Option<f32>,
    /// What a screen reader says of it.
    pub said: String,
}

impl PinnedFace {
    pub fn draw(self, focus: &FocusHandle, cx: &App) -> Stateful<Div> {
        let c = &cx.theme().colors;
        let behind = if self.selected { c.sidebar.blend(c.selected) } else { c.sidebar };
        let color = |color: Hsla| ensure_minimum_contrast(color, behind, APCA_MUTED);
        let face = format!("{}-face", self.selector);
        let name = div()
            .debug_selector({ let name = format!("{}-name", self.selector); move || name })
            .w_full()
            .flex()
            .flex_col()
            .text_center()
            .text_role(TextRole::RowDetail)
            .child(div().w_full().line_clamp(if self.beside.is_some() { 1 } else { 2 }).text_ellipsis().text_color(if self.quiet { color(c.text_muted) } else { c.text }).child(self.name))
            .children(self.beside.map(|computer| div().debug_selector({ let said = format!("{}-beside-{computer}", self.selector); move || said }).w_full().truncate().text_size(crate::theme::scaled(px(11.))).text_color(color(c.text_muted)).child(computer)));
        let pressed = c.pressed;
        let marked = marked_face(self.face, self.mark, pinned_mark_out(self.size), &self.selector, self.selected, cx);
        pressed_with_a_face(self.selector, self.selected, focus, self.said, cx)
            .relative()
            .flex_col()
            .flex_grow(1.)
            .min_w_0()
            .min_h(pinned_height(self.size))
            .gap(space::S1)
            // (A long word keeps to one line in a narrow sidebar too.)
            .px(if self.size < px(44.) { space::S1 } else { space::S2 })
            .py(space::S2)
            .rounded(radius::POPOVER)
            .active(move |cell| cell.bg(pressed))
            // (On a round face's edge.)
            .child(marked.debug_selector(move || face))
            .child(name)
            .children(self.progress.map(|progress| {
                div().absolute().left(space::S3).right(space::S3).bottom(space::S0_5).child(crate::Meter::new(progress).thin())
            }))
    }
}

/// A pinned face `size` large with one line of name, and what's around them.
fn pinned_height(size: Pixels) -> Pixels {
    size + space::S2 * 2. + space::S1 + TextRole::RowDetail.line_height()
}

/// How long a face takes to the middle as it's left alone, or back from it.
pub const LONE_FACE_MOVES: std::time::Duration = crate::motion::MotionDuration::Slow.duration();

/// Where the pinned faces stand on top of a list of [`bot_row`]s: three equal places across, however
/// many there are, as far apart as two rows. The first begins and the third ends where a row does, so
/// what's selected or pointed at has the same edges in both. Each is about as tall as it's wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinnedFaces {
    wide: Pixels,
}

impl PinnedFaces {
    /// How much of its place's width a face takes.
    const FACE: f32 = 0.6;

    /// `wide`: how wide the list's rows are.
    pub fn new(wide: Pixels) -> Self {
        Self { wide }
    }

    /// How large each face is: with as much room around it in a narrow list as in a wide one, up to
    /// [`PINNED_FACE`].
    pub fn face(self) -> Pixels {
        (self.place_wide() * Self::FACE).floor().clamp(NARROW_FACE, PINNED_FACE)
    }

    fn place_wide(self) -> Pixels {
        (self.wide - space::S0_5 * 2.) / 3.
    }

    pub fn draw(self) -> Div {
        div().w_full().grid().grid_cols(3).gap(space::S0_5).mb(space::S1_5)
    }

    /// `face` in its place: in the middle while it stands there `alone`. `from`: it's just come from
    /// that many places to the right (or, less than none, to the left), and moves from there.
    pub fn place(self, face: AnyElement, alone: bool, from: Option<f32>) -> AnyElement {
        let place = div().grid().grid_cols(1).min_w_0().when(alone, |place| place.col_start(2)).child(face);
        let Some(from) = from else { return place.into_any_element() };
        let away = (self.place_wide() + space::S0_5) * from;
        place.with_animation(("lone-face", usize::from(alone)), Animation::new(LONE_FACE_MOVES).with_easing(gpui::ease_out_quint()), move |place, progress| {
            place.relative().left(away * (1. - progress))
        }).into_any_element()
    }
}

/// Where what's being dragged gets pinned, in the place of a face `size` large.
pub fn pin_place(words: impl Into<SharedString>, size: Pixels, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .w_full()
        .min_h(pinned_height(size))
        .flex()
        .items_center()
        .justify_center()
        .px(space::S1)
        .rounded(radius::POPOVER)
        .border_1()
        .border_dashed()
        .border_color(c.border_strong)
        .text_center()
        .text_role(TextRole::RowDetail)
        .text_color(c.text_muted)
        .child(words.into())
}

/// A bot or a group chat in the narrow sidebar: its face, drawn at [`NARROW_FACE`], and its mark.
pub fn narrow_face(selector: String, face: AnyElement, mark: Option<AnyElement>, selected: bool, focus: &FocusHandle, said: String, cx: &App) -> Stateful<Div> {
    let marked = marked_face(face, mark, NARROW_MARK_OUT, &selector, selected, cx);
    pressed_with_a_face(selector, selected, focus, said, cx)
        .flex_none()
        .justify_center()
        .w(px(48.))
        .h(px(46.))
        .rounded(radius::POPOVER)
        .child(marked)
}

/// The two lines beside a face. Keep room for both the name and what's beside it (a bot's
/// computer, when a chat last spoke: its selector and its words), and let the detail yield to the
/// status mark below it.
pub fn bot_lines(
    name: String,
    beside: Option<(String, &str)>,
    detail: AnyElement,
    mark: Option<AnyElement>,
    selected: bool,
    cx: &App,
) -> Div {
    let c = &cx.theme().colors;
    let bg = if selected { c.sidebar.blend(c.selected) } else { c.sidebar };
    let beside = beside.filter(|(_, words)| !words.is_empty()).map(|(selector, words)| {
        div().debug_selector(move || selector).flex_none().max_w(relative(0.42)).truncate()
            .text_role(TextRole::Meta).text_size(crate::theme::scaled(px(11.)))
            .text_color(ensure_minimum_contrast(c.text_muted, bg, APCA_MUTED))
            .child(words.to_owned())
    });
    let line = || div().flex().items_center().min_w_0().gap(space::S1);
    div().flex_1().min_w_0().flex().flex_col()
        .child(line().child(div().flex_1().min_w_0().truncate().text_role(TextRole::RowTitle).semibold()
            .text_color(ensure_minimum_contrast(c.text, bg, APCA_BODY)).child(name)).children(beside))
        .child(line().child(div().flex_1().min_w_0().child(detail)).children(mark))
}

/// The height of a row with columns, before the text size picked ([`crate::theme::scaled`]).
pub const COLUMN_ROW: Pixels = px(32.);
/// The height of a [`ColumnRowHeight::Dense`] row: a line of a tree or another tightly packed list.
pub const COLUMN_ROW_DENSE: Pixels = px(26.);
/// The height of a [`ColumnRowHeight::Tall`] row: one with a mark or a meter beside its name.
pub const COLUMN_ROW_TALL: Pixels = px(40.);
/// The height of a [`ColumnRowHeight::Large`] row: one with a picture beside its words.
pub const COLUMN_ROW_LARGE: Pixels = px(54.);

/// How tall a [`column_row`] is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnRowHeight {
    /// A line of a tree or another tightly packed list (the Files tree).
    Dense,
    /// A plain line of words (an account's limits, the Work Queue's ledger).
    #[default]
    Default,
    /// A row that leads a table's group, with a mark or a meter beside its name (Insights, the
    /// Work Queue's items and lane bands).
    Tall,
    /// A row with a picture beside its words (the Library's list).
    Large,
}

impl ColumnRowHeight {
    pub fn height(self) -> Pixels {
        match self {
            Self::Dense => COLUMN_ROW_DENSE,
            Self::Default => COLUMN_ROW,
            Self::Tall => COLUMN_ROW_TALL,
            Self::Large => COLUMN_ROW_LARGE,
        }
    }
}

/// Where a column's contents sit in its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnAlign {
    Start,
    Center,
    /// Numbers, times and anything read down the column against the edge.
    End,
}

/// A row of a table (an account's limits, the Work Queue's items): one line at one height, its
/// first cell taking the room left and each column after it a fixed width ([`column`]), so they
/// line up from row to row. The screen fills the cells; the row keeps the height, room and words'
/// size the same in every table.
pub fn column_row() -> Div {
    column_row_of(ColumnRowHeight::Default)
}

/// A [`column_row`] of the height given.
pub fn column_row_of(height: ColumnRowHeight) -> Div {
    div()
        .h(crate::theme::scaled(height.height()))
        .px(space::S3)
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S2)
        .rounded(radius::NAV)
        .text_ui(TypeSize::Small)
        .whitespace_nowrap()
}

/// A [`column_row`] that does something when clicked: a wash under the pointer, and a ring where
/// the keyboard is.
pub fn pressable_column_row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    pressable_column_row_of(id, ColumnRowHeight::Default, cx)
}

/// A [`pressable_column_row`] of the height given.
pub fn pressable_column_row_of(id: impl Into<ElementId>, height: ColumnRowHeight, cx: &App) -> Stateful<Div> {
    let (hover, accent) = (cx.theme().colors.hover, cx.theme().colors.accent);
    column_row_of(height)
        .id(id)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .focus_visible(move |s| s.bg(hover).border_1().border_color(accent))
}

/// A [`pressable_column_row`] in a list where one is picked to show more of it (an agent's plans
/// in its usage card, a file in the tree): the selected one keeps the selection's fill, under the
/// pointer too, so it never reads as a row only hovered.
pub fn selectable_column_row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    selectable_column_row_of(id, ColumnRowHeight::Default, selected, cx)
}

/// A [`selectable_column_row`] of the height given.
pub fn selectable_column_row_of(id: impl Into<ElementId>, height: ColumnRowHeight, selected: bool, cx: &App) -> Stateful<Div> {
    let c = &cx.theme().colors;
    let (hover, selected_bg, accent) = (c.hover, c.selected, c.accent);
    column_row_of(height)
        .id(id)
        .cursor_pointer()
        .when(selected, |row| row.bg(selected_bg))
        .when_selected_or(selected, selected_bg, hover)
        .focus_visible(move |s| s.border_1().border_color(accent))
}

/// A column's cell in a [`column_row`]: `width` wide (scaled with the text), its contents placed
/// by `align` and cut short rather than pushing the next column on.
pub fn column(width: Pixels, align: ColumnAlign) -> Div {
    let cell = div().w(crate::theme::scaled(width)).flex_none().flex().items_center().overflow_hidden();
    match align {
        ColumnAlign::Start => cell,
        ColumnAlign::Center => cell.justify_center(),
        ColumnAlign::End => cell.justify_end().text_right(),
    }
}

/// Hover for rows: selected rows keep their fill rather than taking the lighter wash.
trait RowHover: Sized {
    fn when_selected_or(self, selected: bool, selected_bg: gpui::Hsla, hover: gpui::Hsla) -> Self;
}

impl<E: InteractiveElement + Styled> RowHover for E {
    fn when_selected_or(self, selected: bool, selected_bg: gpui::Hsla, hover: gpui::Hsla) -> Self {
        if selected { self.hover(move |s| s.bg(selected_bg)) } else { self.hover(move |s| s.bg(hover)) }
    }
}

/// A section's header in a sidebar: a quiet label, with actions that show under the pointer, and
/// a mark at rest in their place (where a row's sits), as a row's end does.
#[derive(IntoElement)]
pub struct SectionHeader {
    id: ElementId,
    label: SharedString,
    count: Option<SharedString>,
    actions: Vec<AnyElement>,
    mark: Option<AnyElement>,
}

impl SectionHeader {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), count: None, actions: Vec::new(), mark: None }
    }

    /// How many are in it, right after its label ("Staged 3"); it stays under the pointer.
    pub fn count(mut self, count: impl Into<SharedString>) -> Self {
        self.count = Some(count.into());
        self
    }

    /// What it shows at rest at its end (a folded section's unread mark); its actions take its
    /// place under the pointer.
    pub fn mark(mut self, element: impl IntoElement) -> Self {
        self.mark = Some(element.into_any_element());
        self
    }

    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let group: SharedString = format!("section-{:?}", self.id).into();
        let has_mark = self.mark.is_some();
        div()
            .id(self.id)
            .group(group.clone())
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_between()
            .gap(space::S2)
            .h(px(28.))
            .pl(space::S2)
            .pt(space::S2)
            .text_role(TextRole::Meta)
            .text_color(c.text_faint)
            .child(match self.count {
                // (Its count stays whole as its label gives way.)
                Some(count) => div().flex_1().min_w_0().flex().items_center().gap(space::S1).child(div().min_w_0().truncate().child(self.label)).child(div().flex_none().child(count)),
                None => div().flex_1().min_w_0().truncate().child(self.label),
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    // (At rest where a row's end is, under the actions, so nothing shifts.)
                    .children(self.mark.map(|mark| div().mr(space::S2).flex().items_center().group_hover(group.clone(), |s| s.opacity(0.)).child(mark)))
                    .child(
                        div()
                            .when(has_mark, |d| d.absolute().right_0().top_0().bottom_0())
                            .flex()
                            .flex_none()
                            .items_center()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .children(self.actions),
                    ),
            )
    }
}

/// As wide as a description cut to a few lines gets.
pub const DESCRIPTION_WIDTH: Pixels = px(620.);
/// The least room a row's words keep beside its end; with less, the end goes under them.
const WORDS_BESIDE: Pixels = px(120.);

/// How wide the labels of rows that say a value ([`ListRow::value`]) are.
pub const LABEL_WIDTH: Pixels = px(108.);

/// How much room a [`ListRow`] has over and under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowSpacing {
    /// A row of a card or a page's list: 16 px over and under.
    #[default]
    Sparse,
    /// A folded line, a list's search, a dense list: 12 px.
    Dense,
}

/// One row of a list, the one way a list's row is drawn: what's at its start (a tile, a mark),
/// its title (and what's beside it) over its description, what's under that (a notice, a reason),
/// then its end slot (a value, a control, buttons at [`crate::ButtonSize::Row`]), which what's
/// shown under the pointer can take the place of. A row that folds has its chevron at its end (⌄
/// while folded, ⌃ while open), its title flush with the rest. One that opens what it names is
/// pressed whole, its › at the end. In a card drawn a row at a time ([`ListRow::in_card`]), it
/// draws its piece of the card's edge and a hairline under it, but under the last. Titles stay on
/// one line unless [`ListRow::wrap_title`] is set. Descriptions always wrap.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    selector: Option<String>,
    title: SharedString,
    wrap_title: bool,
    end_under: bool,
    title_extra: Vec<AnyElement>,
    title_shrinks: Option<AnyElement>,
    description: Option<AnyElement>,
    below: Vec<AnyElement>,
    leads: Option<(AnyElement, Pixels)>,
    body: Option<AnyElement>,
    start_slot: Option<AnyElement>,
    end_slot: Vec<AnyElement>,
    end_slot_on_hover: Option<AnyElement>,
    toggle: Option<bool>,
    on_click: Option<ClickHandler>,
    /// Whether its › shows (a row that opens what it names).
    opens: bool,
    card: Option<(bool, bool)>,
    spacing: RowSpacing,
    shown: Option<RowState>,
    inset: bool,
    /// With no card, on the page itself; whether its hairline is under it.
    ruled: Option<bool>,
    cut: Option<usize>,
    /// What its title says of it, beside it.
    value: Option<AnyElement>,
    selected: bool,
    muted: bool,
    danger: bool,
    tab_stop: bool,
    mono: bool,
    /// One of a few choices, and whether it's the one picked.
    option: Option<bool>,
    /// It adds to its card.
    adds: bool,
}

impl ListRow {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            selector: None,
            title: title.into(),
            wrap_title: false,
            end_under: false,
            title_extra: Vec::new(),
            title_shrinks: None,
            description: None,
            below: Vec::new(),
            leads: None,
            body: None,
            start_slot: None,
            end_slot: Vec::new(),
            end_slot_on_hover: None,
            toggle: None,
            on_click: None,
            opens: false,
            card: None,
            spacing: RowSpacing::Sparse,
            shown: None,
            inset: false,
            ruled: None,
            cut: None,
            value: None,
            selected: false,
            muted: false,
            danger: false,
            tab_stop: false,
            mono: false,
            option: None,
            adds: false,
        }
    }

    /// One of a few choices in a card of other rows, by the radio at its start: pressed whole, and
    /// reached with Tab. (Choices alone in their card are [`crate::option_list`]'s.)
    pub fn option(id: impl Into<ElementId>, title: impl Into<SharedString>, selected: bool) -> Self {
        let mut row = Self::new(id, title).spacing(RowSpacing::Dense).tab_stop();
        row.option = Some(selected);
        row
    }

    /// The last row of a card that adds one to it ("Add a Command…"): a plus and quiet words,
    /// pressed whole. One that asks which first is a [`crate::PopoverMenu::row`]'s trigger.
    pub fn add(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        let mut row = Self::new(id, title).spacing(RowSpacing::Dense).muted(true).tab_stop();
        row.adds = true;
        row
    }

    /// Its title as it's typed (a command, a file, an address): in the code font.
    pub fn mono_title(mut self) -> Self {
        self.mono = true;
        self
    }

    /// What it does can't be undone (Delete…): its title in the danger colour.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Reached with Tab, a wash on it while the keyboard's there; Return or Space presses it.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self
    }

    /// Found by this in tests (`debug_bounds`); its id's words otherwise.
    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Keep instructions and warnings readable beside an action in a narrow window.
    pub fn wrap_title(mut self) -> Self {
        self.wrap_title = true;
        self
    }

    /// Its end goes under its words where they'd have too little room beside it (a field or a long
    /// choice in a narrow window).
    pub fn end_under_when_narrow(mut self) -> Self {
        self.end_under = true;
        self
    }

    /// Align a small icon, dot or spinner with the other status marks in a group of rows.
    pub fn status_mark(self, mark: impl IntoElement) -> Self {
        self.start_slot(div().flex().items_center().justify_center().size(space::S5).child(mark))
    }

    /// Its quiet line under the title, wrapping.
    pub fn description(self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        if words.is_empty() {
            return self;
        }
        self.description_element(Description { words, found: None })
    }

    /// The same, with what was looked for in it (a byte range of `words`) standing out.
    pub fn description_found(self, words: impl Into<SharedString>, found: std::ops::Range<usize>) -> Self {
        self.description_element(Description { words: words.into(), found: Some(found) })
    }

    /// Its description drawn some other way (cut in its middle, a notice in its place).
    pub fn description_element(mut self, element: impl IntoElement) -> Self {
        self.description = Some(element.into_any_element());
        self
    }

    /// Something right after the title (a badge, a status chip).
    pub fn title_extra(mut self, element: impl IntoElement) -> Self {
        self.title_extra.push(element.into_any_element());
        self
    }

    /// The same, giving way before the title in a narrow window (a chip of someone's own words,
    /// [`crate::small::Chip::shrinks`]).
    pub fn title_extra_shrinks(mut self, element: impl IntoElement) -> Self {
        self.title_shrinks = Some(element.into_any_element());
        self
    }

    /// Under its description: a reason, a notice, a flow it leads.
    pub fn below(mut self, element: impl IntoElement) -> Self {
        self.below.push(element.into_any_element());
        self
    }

    /// Something taller it leads, under all of it (a sign-in's form): its start and end stay beside
    /// its title, however tall that grows. `start`: how wide its start slot is, to line up with
    /// its words.
    pub fn leads(mut self, element: impl IntoElement, start: Pixels) -> Self {
        self.leads = Some((element.into_any_element(), start));
        self
    }

    /// In place of its title and description: one control across the row (a list's search).
    pub fn body(mut self, element: impl IntoElement) -> Self {
        self.body = Some(element.into_any_element());
        self
    }

    pub fn start_slot(mut self, element: impl IntoElement) -> Self {
        self.start_slot = Some(element.into_any_element());
        self
    }

    /// At its end; several are laid side by side.
    pub fn end_slot(mut self, element: impl IntoElement) -> Self {
        self.end_slot.push(element.into_any_element());
        self
    }

    /// Takes the end slot's place while the pointer is over the row (or [`RowState::Hovered`]).
    pub fn end_slot_on_hover(mut self, element: impl IntoElement) -> Self {
        self.end_slot_on_hover = Some(element.into_any_element());
        self
    }

    /// It folds: its chevron at its end, after everything else there (⌄ folded, ⌃ open). Give it
    /// [`ListRow::on_click`].
    pub fn toggle(mut self, open: impl Into<Option<bool>>) -> Self {
        self.toggle = open.into();
        self
    }

    /// Pressed whole (a folded line opens or folds), a wash under the pointer.
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Pressed whole, it opens what it names: a › at its end.
    pub fn opens(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self.opens = true;
        self
    }

    /// One row of a card drawn a row at a time: whether it's the card's first and last.
    pub fn in_card(mut self, first: bool, last: bool) -> Self {
        self.card = Some((first, last));
        self
    }

    pub fn spacing(mut self, spacing: RowSpacing) -> Self {
        self.spacing = spacing;
        self
    }

    pub fn shown(mut self, state: RowState) -> Self {
        self.shown = Some(state);
        self
    }

    /// A row of a list that isn't in a card, in a column: its wash (under the pointer, selected)
    /// reaches 8 px past its words at each side, with a navigation row's corners, so its words stay
    /// lined up with its header's.
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// A row to read, on the page itself: a hairline under it and no card, its words lined up with
    /// its header's, its wash reaching 8 px past them, its end beside its title. Without `line`,
    /// what it opened is under it: no hairline, and no wash.
    pub fn ruled(mut self, line: bool) -> Self {
        self.ruled = Some(line);
        self
    }

    /// Its description cut to so many lines, and never wider than is good to read.
    pub fn description_lines(mut self, lines: usize) -> Self {
        self.cut = Some(lines);
        self
    }

    /// A setting on the page itself: its title is a quiet label in a column of [`LABEL_WIDTH`], and
    /// `value` stands beside it, its description under that.
    pub fn value(mut self, value: impl IntoElement) -> Self {
        self.value = Some(value.into_any_element());
        self
    }

    /// The one it was opened for, or picked: the selected wash, as a sidebar row's.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Its title in the second text level: one that can't be picked now.
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }
}

/// A row's quiet line, wrapping.
#[derive(IntoElement)]
struct Description {
    words: SharedString,
    found: Option<std::ops::Range<usize>>,
}

impl RenderOnce for Description {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (words, stands_out) = (self.words, gpui::HighlightStyle { color: Some(c.text), font_weight: Some(gpui::FontWeight::SEMIBOLD), ..Default::default() });
        let found = self.found.filter(|found| words.get(found.clone()).is_some()).map(|found| (found, stands_out));
        div().text_ui(TypeSize::Small).text_color(c.text_muted).child(gpui::StyledText::new(words).with_highlights(found))
    }
}

impl RenderOnce for ListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (pressed, selected) = (c.pressed, self.selected);
        // (A selected row keeps its fill under the pointer.)
        let hover = if selected { c.selected } else { c.hover };
        let selector = self.selector.unwrap_or_else(|| format!("{}", self.id));
        let group: SharedString = format!("list-row-{selector}").into();
        let hovered = self.shown == Some(RowState::Hovered);
        let last = self.card.is_some_and(|(_, last)| last);
        let name = self.title.clone();
        // (A radio and a plus take a status mark's room, so the words after them line up.)
        let mark = |mark: AnyElement| div().flex().items_center().justify_center().size(space::S5).child(mark).into_any_element();
        let start_slot = match (self.start_slot, self.option) {
            (Some(start), _) => Some(start),
            (None, Some(selected)) => Some(mark(crate::option_card::radio(selected, c.accent, cx).into_any_element())),
            (None, None) => self.adds.then(|| mark(Icon::new(IconName::Plus).size(IconSize::Nav).color(c.icon).into_any_element())),
        };
        let words = match (self.body, self.value) {
            (Some(body), _) => div().flex_1().min_w_0().child(body),
            (None, Some(value)) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_start()
                .gap(space::S4)
                .child(div().w(LABEL_WIDTH).flex_none().truncate().text_ui(TypeSize::Body).text_color(c.text_muted).child(self.title))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5).text_ui(TypeSize::Body).text_color(c.text).child(value).children(self.description).children(self.below)),
            (None, None) => div()
                .flex_1()
                .min_w(if self.end_under { WORDS_BESIDE } else { px(0.) })
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .when(!self.title.is_empty() || !self.title_extra.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .min_w_0()
                            .child(div().min_w_0().when(!self.wrap_title, |d| d.truncate()).map(|d| if self.mono { d.text_mono(TypeSize::Body) } else { d.text_ui(TypeSize::Body).when(!self.adds, |d| d.medium()) }).text_color(if self.danger { c.danger } else if self.muted { c.text_muted } else { c.text }).child(self.title))
                            // (Long before the title: it's what the row is known by.)
                            .children(self.title_shrinks.map(|e| div().flex().flex_shrink(20.).min_w_0().items_center().child(e)))
                            .children(self.title_extra.into_iter().map(|e| div().flex().flex_none().items_center().child(e))),
                    )
                })
                .children(self.description.map(|words| match self.cut {
                    // (Without the cut's own box, a wrapping line would be cut mid-word.)
                    Some(lines) => div().max_w(DESCRIPTION_WIDTH).line_clamp(lines).text_ellipsis().text_ui(TypeSize::Small).child(words).into_any_element(),
                    None => words,
                }))
                .children(self.below),
        };
        // (Beside a title over two lines of words, its end keeps to the title's line.)
        let title_line = |d: Div| d.when(self.ruled.is_some(), |d| d.h(TypeSize::Body.line_height()));
        let end = (!self.end_slot.is_empty()).then(|| title_line(div().flex().flex_none().items_center().gap(space::S2).children(self.end_slot)));
        // Its end slot, or what takes its place under the pointer.
        let end: Option<AnyElement> = match (end, self.end_slot_on_hover) {
            (end, None) => end.map(IntoElement::into_any_element),
            (end, Some(swap)) => Some(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .child(div().flex().items_center().when(!hovered, |d| d.invisible().group_hover(group.clone(), |s| s.visible())).child(swap))
                    .children(end.map(|end| {
                        div().absolute().inset_0().flex().items_center().justify_end().when(hovered, |d| d.invisible()).when(!hovered, |d| d.group_hover(group.clone(), |s| s.invisible())).child(end)
                    }))
                    .into_any_element(),
            ),
        };
        let pressable = self.on_click.is_some();
        // (A folded line's chevron, last at its end.)
        let toggle = self.toggle.map(|open| {
            let selector = format!("{selector}-fold");
            title_line(div().debug_selector(move || selector).flex().flex_none().items_center()).child(crate::Disclosure::new(open).vertical().nav().strong())
        });
        let room = match self.spacing {
            RowSpacing::Sparse => space::S4,
            RowSpacing::Dense => space::S3,
        };
        let on_page = self.ruled.is_some();
        let washed = self.ruled != Some(false);
        let ruled = self.ruled.unwrap_or(self.card.is_some() && !last);
        let indent = |start: Pixels| if start > px(0.) { start + space::S3 } else { px(0.) };
        let leads = self.leads.map(|(element, start)| div().pl(indent(start)).pb(room).child(element));
        let inner = div()
            .relative()
            .flex()
            .map(|d| if on_page { d.items_start() } else { d.items_center() })
            .gap(space::S3)
            .when(self.end_under, |d| d.flex_wrap().gap_y(space::S2))
            .py(room)
            .when(on_page && !washed, |d| d.pb(space::S1))
            .when(ruled && leads.is_none(), |d| d.border_b_1().border_color(c.border))
            .children(start_slot.map(|start| div().flex().flex_none().items_center().child(start)))
            .child(words)
            .children(end)
            .children(toggle)
            .when(self.opens, |d| d.child(title_line(div().flex().flex_none().items_center()).child(Icon::new(IconName::ChevronRight).size(IconSize::Nav).color(c.icon))));
        let row = match self.card {
            Some((first, last)) => card_piece(first, last, cx).card_corners(first, last).px(space::S5),
            None if self.inset => div().mx(-space::S2).px(space::S2).rounded(radius::NAV),
            None => div().w_full(),
        };
        let wash_group = group.clone();
        let mut row = row
            .id(self.id)
            .group(group)
            .debug_selector(move || selector)
            .map(|d| {
                let fill = if self.shown == Some(RowState::Pressed) {
                    Some(pressed)
                } else if hovered && pressable {
                    Some(hover)
                } else {
                    selected.then_some(c.selected)
                };
                if !on_page {
                    return d.when_some(fill, |d, fill| d.bg(fill));
                }
                // (Its wash stands clear of the hairlines over and under it.)
                let wash = div().id("wash").absolute().top(px(3.)).bottom(px(3.)).left(-space::S2).right(-space::S2).rounded(radius::NAV);
                d.relative().when(washed, |d| {
                    d.child(wash.when_some(fill, |d, fill| d.bg(fill)).when(pressable, |d| {
                        d.group_hover(wash_group.clone(), move |s| s.bg(hover)).group_active(wash_group, move |s| s.bg(pressed))
                    }))
                })
            })
            .child(match leads {
                Some(leads) => div().when(ruled, |d| d.border_b_1().border_color(c.border)).child(inner).child(leads),
                None => inner,
            });
        if let Some(handler) = self.on_click {
            row = row.cursor_pointer().when(!on_page, |d| d.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed))).on_click(move |e, w, cx| handler(e, w, cx));
        }
        if self.tab_stop && pressable {
            row = row.tab_index(0).focus_visible(move |s| s.bg(hover));
        }
        if let Some(selected) = self.option {
            row = row.role(gpui::Role::RadioButton).aria_label(name).aria_toggled(selected.into());
        } else if self.adds {
            row = row.role(gpui::Role::Button).aria_label(name);
        }
        row
    }
}

/// How a [`TextRow`]'s text behaves when it reaches the edge of its container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRowMode {
    /// Stays on one line and clips with an ellipsis inside its container.
    Truncate,
    /// Wraps onto multiple lines inside its container.
    Wrap,
}

/// A shared horizontal text row that keeps text strictly within its container's width:
/// - [`TextRow::truncated`] for single-line rows (step summaries, step rows, popover rows, status
///   lines) that clip with an ellipsis while keeping leading and trailing slots intact.
/// - [`TextRow::wrapping`] for multi-line rows (answer options, choices, descriptions) that wrap
///   cleanly inside the container and align leading elements to the first line.
#[derive(IntoElement)]
pub struct TextRow {
    id: ElementId,
    selector: Option<String>,
    mode: TextRowMode,
    text: SharedString,
    custom_body: Option<AnyElement>,
    secondary: Option<(SharedString, bool, Option<Hsla>)>,
    secondary_size: Option<TypeSize>,
    extra: Option<(SharedString, Option<Hsla>)>,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    fill: bool,
    max_lines: Option<usize>,
    gap: Pixels,
    text_size: TypeSize,
    text_color: Option<Hsla>,
    font_weight: Option<FontWeight>,
    mono: bool,
}

impl TextRow {
    /// A single-line row whose text clips with an ellipsis inside its container.
    pub fn truncated(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self::new(id, text, TextRowMode::Truncate)
    }

    /// A multi-line row whose text wraps cleanly inside its container.
    pub fn wrapping(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self::new(id, text, TextRowMode::Wrap)
    }

    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, mode: TextRowMode) -> Self {
        Self {
            id: id.into(),
            selector: None,
            mode,
            text: text.into(),
            custom_body: None,
            secondary: None,
            secondary_size: None,
            extra: None,
            leading: Vec::new(),
            trailing: Vec::new(),
            fill: true,
            max_lines: None,
            gap: space::S2,
            text_size: TypeSize::Small,
            text_color: None,
            font_weight: None,
            mono: false,
        }
    }

    /// Limits a wrapping row to at most `lines` lines, ending the last line in an ellipsis when
    /// clipped (preventing GPUI's bare `line_clamp` from hard-clipping mid-word).
    pub fn max_lines(mut self, lines: usize) -> Self {
        self.max_lines = Some(lines);
        self
    }

    /// Attaches a debug selector to the row (and `<selector>-text` to its text slot) for tests.
    pub fn debug_selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Keeps trailing items immediately after short text instead of pinning them to the right edge
    /// (for compact rows like step summaries and tool steps). Still truncates inside the container.
    pub fn hug(mut self) -> Self {
        self.fill = false;
        self
    }

    /// Pins trailing items to the far right edge while the text fills the space between.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    pub fn text_size(mut self, size: TypeSize) -> Self {
        self.text_size = size;
        self
    }

    pub fn text_color(mut self, color: Hsla) -> Self {
        self.text_color = color.into();
        self
    }

    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight = Some(weight);
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    /// Adds a non-shrinking leading element (icon, keycap, spinner, status dot).
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading.push(element.into_any_element());
        self
    }

    /// Adds a non-shrinking leading element centred inside a fixed-width slot.
    pub fn leading_slot(mut self, width: Pixels, element: impl IntoElement) -> Self {
        self.leading.push(
            div().flex().flex_none().w(width).items_center().justify_center().child(element).into_any_element(),
        );
        self
    }

    /// Adds a secondary truncated text segment (such as a tool step's command or file target).
    pub fn secondary(mut self, text: impl Into<SharedString>, mono: bool, color: Option<Hsla>) -> Self {
        self.secondary = Some((text.into(), mono, color));
        self
    }

    /// Sets the type size for the secondary text segment (defaults to the row's `text_size`).
    pub fn secondary_size(mut self, size: TypeSize) -> Self {
        self.secondary_size = Some(size);
        self
    }

    /// Adds a third muted truncated text segment (such as a group's prior summary while running).
    pub fn extra(mut self, text: impl Into<SharedString>, color: Option<Hsla>) -> Self {
        self.extra = Some((text.into(), color));
        self
    }

    /// Replaces the text child with a custom element placed inside the row's bounded text slot.
    pub fn body(mut self, element: impl IntoElement) -> Self {
        self.custom_body = Some(element.into_any_element());
        self
    }

    /// Adds a non-shrinking trailing element (chevron, badge, count, status, action).
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }

    /// Builds the row as a `Stateful<Div>` so callers can chain padding, hover, click, or tooltips
    /// while keeping all width-containment invariants intact.
    pub fn into_div(self, cx: &App) -> Stateful<Div> {
        let c = &cx.theme().colors;
        let color = self.text_color.unwrap_or(c.text);
        let row_selector = self.selector.clone();
        let text_selector = self.selector.as_ref().map(|s| format!("{s}-text"));
        let secondary_selector = self.selector.map(|s| format!("{s}-secondary"));
        let leading = self.leading.into_iter().map(|el| div().flex().flex_none().items_center().child(el));
        let trailing: Vec<AnyElement> = self
            .trailing
            .into_iter()
            .map(|el| div().flex().flex_none().items_center().child(el).into_any_element())
            .collect();

        let mut row = div()
            .id(self.id)
            .when_some(row_selector, |d, selector| d.debug_selector(move || selector))
            .w_full()
            .min_w_0()
            .flex()
            .gap(self.gap)
            .when(self.mono, |d| d.text_mono(self.text_size))
            .when(!self.mono, |d| d.text_ui(self.text_size))
            .text_color(color)
            .when_some(self.font_weight, |d, w| d.font_weight(w));

        match self.mode {
            TextRowMode::Truncate => {
                row = row.items_center().overflow_hidden().children(leading);
                let has_after_primary = self.secondary.is_some() || self.extra.is_some();
                let mut inner = div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(self.gap)
                    .when_some(text_selector, |d, selector| d.debug_selector(move || selector));

                if let Some(custom) = self.custom_body {
                    inner = inner.child(div().min_w_0().truncate().child(custom));
                } else if has_after_primary {
                    let secondary_size = self.secondary_size.unwrap_or(self.text_size);
                    // Keep short leading verbs ("Ran", "Read") untruncated while still capping an
                    // unusually long primary label so it can never push the row past its container.
                    // (None: the second starts the row.)
                    inner = inner
                        .children((!self.text.is_empty()).then(|| {
                            div()
                                .flex_none()
                                .max_w(relative(0.6))
                                .min_w_0()
                                .truncate()
                                .child(self.text)
                        }))
                        .children(self.secondary.map(|(sec, sec_mono, sec_color)| {
                            div()
                                .when_some(secondary_selector, |d, selector| d.debug_selector(move || selector))
                                .min_w_0()
                                .truncate()
                                .font_weight(crate::theme::REGULAR)
                                .when(sec_mono, |d| d.text_mono(secondary_size))
                                .when(!sec_mono, |d| d.text_ui(secondary_size))
                                .text_color(sec_color.unwrap_or(c.text_faint))
                                .child(sec)
                        }))
                        .children(self.extra.map(|(extra, extra_color)| {
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(extra_color.unwrap_or(c.text_faint))
                                .child(extra)
                        }));
                } else if !self.text.is_empty() {
                    inner = inner.child(div().min_w_0().truncate().child(self.text));
                }

                if self.fill {
                    row.child(inner).children(trailing)
                } else {
                    row.child(inner.children(trailing))
                }
            }
            TextRowMode::Wrap => {
                let body = div()
                    .flex_1()
                    .min_w_0()
                    .when_some(self.max_lines, |d, lines| d.line_clamp(lines).text_ellipsis())
                    .when_some(text_selector, |d, selector| d.debug_selector(move || selector))
                    .map(|d| match self.custom_body {
                        Some(custom) => d.child(custom),
                        None => d.child(self.text),
                    });
                row.items_start().children(leading).child(body).children(trailing)
            }
        }
    }
}

impl RenderOnce for TextRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.into_div(cx)
    }
}

/// One row's piece of a card drawn a row at a time (the bot pages): the card's sides, its
/// top on the first row and its bottom on the last, each with the card's rounded corners. It
/// has no padding of its own: what's inside spans its full width, so a hover fill reaches both
/// sides (give the inside [`CardCorners::card_corners`] and its own padding).
pub fn card_piece(first: bool, last: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .w_full()
        .bg(c.card)
        .border_color(c.border)
        .border_l_1()
        .border_r_1()
        .when(first, |d| d.rounded_t(radius::POPOVER).border_t_1())
        .when(last, |d| d.rounded_b(radius::POPOVER).border_b_1())
}

/// The hairline between two rows of a card, inset from its sides.
pub fn card_hairline(inset: Pixels, _cx: &App) -> crate::Divider {
    crate::Divider::horizontal().mx(inset)
}

/// Gives a row inside a [`card_piece`] the card's corners where it has them, so its hover and
/// pressed fill takes the card's shape (drawing clips to squares, not to the card's corners).
pub trait CardCorners: Styled + Sized {
    fn card_corners(self, first: bool, last: bool) -> Self {
        // (Inside the card's 1 px edge.)
        let inner = radius::POPOVER - px(1.);
        let shaped = if first { self.rounded_t(inner) } else { self };
        if last { shaped.rounded_b(inner) } else { shaped }
    }
}

impl<T: Styled> CardCorners for T {}
