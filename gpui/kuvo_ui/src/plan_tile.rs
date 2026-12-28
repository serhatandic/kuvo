//! The plans someone may pay for, each once: a large tile that a press anywhere on signs in, and a
//! small one for a maker whose plan comes with a key. A tile stays where it is whatever goes on in
//! it: only its words, its end and its spinner change.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, FocusHandle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    button::{Button, ButtonSize, ShownState},
    icon::{Icon, IconName, IconSize, Mark},
    tab_order,
    theme::{ActiveTheme, Colors, StyledType, TypeSize},
};

/// How tall a tile is at the usual text size.
pub const TILE: f32 = 60.;
/// How large its mark is, and how far in the mark's middle is. It's half way down.
pub const MARK: f32 = 22.;
pub const MARK_IN: f32 = 26.;
pub const CORNER: f32 = 12.;
/// A key's chip, likewise.
pub const CHIP: f32 = 32.;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type HoverHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// A tile's and a chip's fill, on the window's surface: at rest, under the pointer, pressed.
pub fn fills(c: &Colors) -> [Hsla; 3] {
    let rest = c.surface.blend(c.element);
    [rest, rest.blend(c.hover), rest.blend(c.pressed)]
}

/// What's at a tile's end.
enum End {
    Nothing,
    /// What a press anywhere on the tile does.
    Does(SharedString, ClickHandler),
    /// It's in use: a check and a word.
    Ready(SharedString),
    /// Something's going on, and how to call it off.
    Busy(Option<Button>),
}

/// One plan: its mark, its name and what runs it, or how it's going.
#[derive(IntoElement)]
pub struct PlanTile {
    id: SharedString,
    mark: Mark,
    name: SharedString,
    under: SharedString,
    end: End,
    stopped: bool,
    lit: bool,
    shown: Option<ShownState>,
    focus: Option<FocusHandle>,
    on_hover: Option<HoverHandler>,
}

impl PlanTile {
    pub fn new(id: impl Into<SharedString>, mark: Mark, name: impl Into<SharedString>, under: impl Into<SharedString>) -> Self {
        Self { id: id.into(), mark, name: name.into(), under: under.into(), end: End::Nothing, stopped: false, lit: false, shown: None, focus: None, on_hover: None }
    }

    /// The place of a plan nobody knows the name of yet: as large as one, still, with nothing in it.
    pub fn waiting(id: impl Into<gpui::ElementId>) -> Waiting {
        Waiting(id.into())
    }

    /// A press anywhere on it does this.
    pub fn does(mut self, action: impl Into<SharedString>, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.end = End::Does(action.into(), Rc::new(handler));
        self
    }

    /// It's in use already ("Signed in").
    pub fn ready(mut self, word: impl Into<SharedString>) -> Self {
        self.end = End::Ready(word.into());
        self
    }

    /// It's on its way: a spinner, and the button that calls it off (made ghost and small here).
    pub fn busy(mut self, stop: Option<Button>) -> Self {
        self.end = End::Busy(stop);
        self
    }

    /// Its second line is why it stopped.
    pub fn stopped(mut self, stopped: bool) -> Self {
        self.stopped = stopped;
        self
    }

    /// The pointer is on it (told by [`Self::on_hover`]).
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// The keyboard's place in it: the tile, or its button while it's busy.
    pub fn track_focus(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    /// Shown as the pointer or the keyboard would leave it, for the gallery.
    pub fn shown(mut self, state: ShownState) -> Self {
        self.lit = state != ShownState::Focused;
        self.shown = Some(state);
        self
    }

    /// Its words and its end, as large as what they're put in, without its mark and its fill: for
    /// one that's turning into something else.
    pub fn words(self, cx: &App) -> Div {
        let c = &cx.theme().colors;
        let lit = self.lit;
        let end: Option<AnyElement> = match self.end {
            End::Nothing => None,
            End::Does(action, _) => Some(div().text_ui(TypeSize::Small).medium().text_color(if lit { c.text } else { c.text_muted }).child(action).into_any_element()),
            End::Ready(word) => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success))
                    .child(word)
                    .into_any_element(),
            ),
            End::Busy(stop) => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(crate::small::spinner(format!("{}-turns", self.id), IconSize::Nav, c.text_muted))
                    .children(stop.map(|stop| div().mr(px(-8.)).child(stop.ghost().quiet().size(ButtonSize::Row))))
                    .into_any_element(),
            ),
        };
        div()
            .size_full()
            .pl(px(MARK_IN * 2. - 2.))
            .pr(px(14.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).truncate().child(self.name))
                    .child(div().text_ui(TypeSize::Caption).text_color(if self.stopped { c.danger } else { c.text_muted }).truncate().child(self.under)),
            )
            .children(end.map(|end| div().flex_none().child(end)))
    }
}

#[derive(IntoElement)]
pub struct Waiting(gpui::ElementId);

impl RenderOnce for Waiting {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let [rest, ..] = fills(&cx.theme().colors);
        let selector = self.0.to_string();
        div().id(self.0).debug_selector(move || selector).size_full().rounded(px(CORNER)).bg(rest).opacity(0.5).role(gpui::Role::Group).aria_label("Loading")
    }
}

impl RenderOnce for PlanTile {
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let click = match &self.end {
            End::Does(_, click) => Some(click.clone()),
            _ => None,
        };
        let ring = crate::button::offset_focus_ring(c.surface, c.focus_ring);
        let [rest, over, down] = fills(&c);
        let (lit, focused, pressed) = (self.lit && click.is_some(), self.shown == Some(ShownState::Focused), self.shown == Some(ShownState::Pressed));
        // (While it's busy the keyboard's place is its button's.)
        let focus = self.focus.take();
        if let (End::Busy(stop), Some(focus)) = (&mut self.end, &focus) {
            *stop = stop.take().map(|stop| stop.track_focus(tab_order::stop(focus)));
        }
        let focus = focus.filter(|_| click.is_some()).map(|focus| tab_order::stop(&focus));
        let hover = self.on_hover.take();
        let named: SharedString = match &self.end {
            End::Does(action, _) => format!("{}, {}. {action}", self.name, self.under).into(),
            End::Ready(word) => format!("{}, {}. {word}", self.name, self.under).into(),
            _ => format!("{}, {}", self.name, self.under).into(),
        };
        let selector = self.id.to_string();
        let mark = std::mem::replace(&mut self.mark, Mark::new("")).size(px(MARK));
        div()
            .id(self.id.clone())
            .debug_selector(move || selector)
            .relative()
            .size_full()
            .rounded(px(CORNER))
            .bg(if pressed { down } else if lit { over } else { rest })
            .role(if click.is_some() { gpui::Role::Button } else { gpui::Role::Group })
            .aria_label(named)
            .when(focused, |d| d.shadow(ring.clone()))
            .when_some(focus.as_ref(), |d, focus| d.track_focus(focus))
            .when_some(hover, |d, hover| d.on_hover(move |on, window, cx| hover(on, window, cx)))
            .when_some(click, |d, click| {
                d.cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(over))
                    .active(move |s| s.bg(down))
                    .focus_visible(move |s| s.shadow(ring))
                    .on_click(move |event, window, cx| click(event, window, cx))
            })
            .child(div().absolute().left(px(MARK_IN - MARK / 2.)).top_0().h_full().flex().items_center().child(mark))
            .child(self.words(cx))
    }
}

/// A maker whose plan comes with a key, or what opens the list of all of them.
#[derive(IntoElement)]
pub struct PlanChip {
    id: SharedString,
    name: SharedString,
    mark: Option<Mark>,
    ready: bool,
    selected: bool,
    shown: Option<ShownState>,
    focus: Option<FocusHandle>,
    on_click: Option<ClickHandler>,
}

impl PlanChip {
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self { id: id.into(), name: name.into(), mark: None, ready: false, selected: false, shown: None, focus: None, on_click: None }
    }

    /// Its maker's mark, in the words' muted colour. Without one, a key.
    pub fn mark(mut self, mark: Mark) -> Self {
        self.mark = Some(mark);
        self
    }

    /// There's a key for it already.
    pub fn ready(mut self, ready: bool) -> Self {
        self.ready = ready;
        self
    }

    /// What it opened is open.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn track_focus(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

    pub fn shown(mut self, state: ShownState) -> Self {
        self.shown = Some(state);
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for PlanChip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let ring = crate::button::offset_focus_ring(c.surface, c.focus_ring);
        let [rest, over, down] = fills(&c);
        let raised = self.selected || matches!(self.shown, Some(ShownState::Hovered | ShownState::Pressed));
        let named: SharedString = if self.ready { format!("{}, signed in", self.name).into() } else { self.name.clone() };
        let selector = self.id.to_string();
        let mark = match self.mark {
            Some(mark) => mark.size(px(15.)).color(c.text_muted).into_any_element(),
            None => Icon::new(IconName::Key).size(IconSize::Nav).color(c.icon).into_any_element(),
        };
        div()
            .id(self.id)
            .debug_selector(move || selector)
            .h(crate::theme::scaled(px(CHIP)))
            .flex_none()
            .px(px(11.))
            .rounded(px(9.))
            .bg(if raised { over } else { rest })
            .flex()
            .items_center()
            .gap(px(8.))
            .role(gpui::Role::Button)
            .aria_label(named)
            .when(self.shown == Some(ShownState::Focused), |d| d.shadow(ring.clone()))
            .when_some(self.focus.as_ref(), |d, focus| d.track_focus(&tab_order::stop(focus)))
            .when_some(self.on_click, |d, click| {
                d.cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(over))
                    .active(move |s| s.bg(down))
                    .focus_visible(move |s| s.shadow(ring))
                    .on_click(move |event, window, cx| click(event, window, cx))
            })
            .child(mark)
            .child(div().text_ui(TypeSize::Small).text_color(c.text).child(self.name))
            .when(self.ready, |d| d.child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success)))
    }
}
