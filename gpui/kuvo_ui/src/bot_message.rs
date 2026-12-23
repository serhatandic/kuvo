//! A message of a bot's in its own chat: its face where the message starts, its words in a column
//! beside it, in line with those of the [`crate::WorkingLine`]; and what can be done with it, in a row
//! under it that shows while it's pointed at or the keyboard is in it. And what it did that's no
//! message, as one quiet line.

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, canvas, prelude::FluentBuilder as _, div, px, relative,
};

use crate::{
    Disclosure, IconSize, OpensMark,
    bot::{Face, Look},
    button::line_focus,
    chat_list::{OnReach, Reached},
    theme::{ActiveTheme, StyledType as _, TypeSize, radius, scaled, space},
    working_line::{FACE, FACE_GAP, Worker},
};

/// A face over its bot's name.
const LARGE: f32 = 48.;

/// How far a bot's words are set in: past its face.
pub fn bot_message_inset() -> Pixels {
    scaled(px(FACE + FACE_GAP))
}

/// A bot's face where its message starts, still: at the working line's size, looking at you.
#[derive(IntoElement)]
pub struct MessageFace {
    worker: Worker,
    size: f32,
}

impl MessageFace {
    pub fn new(worker: Worker) -> Self {
        Self { worker, size: FACE }
    }

    /// Over its name, in a chat with nothing in it yet.
    pub fn large(mut self) -> Self {
        self.size = LARGE;
        self
    }
}

impl RenderOnce for MessageFace {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let body = self.worker.body();
        let paints = move |bounds, _, window: &mut Window, cx: &mut App| {
            if let Some((shape, color)) = &body {
                let tone = cx.theme().colors.art.bot;
                Face::new(Look::Rest).paint(bounds, *shape, color, &tone, window);
            }
        };
        canvas(|_, _, _| (), paints).size(scaled(px(self.size))).flex_none()
    }
}

/// What can be done with a message, under it: there while the pointer is on its `group`, while it's
/// `shown`, and while the keyboard is in it. It never leaves the keyboard's or VoiceOver's way.
#[derive(IntoElement)]
pub struct MessageActions {
    id: ElementId,
    group: SharedString,
    shown: bool,
    child: AnyElement,
    on_reach: Option<OnReach>,
}

impl MessageActions {
    pub fn new(id: impl Into<ElementId>, group: impl Into<SharedString>, shown: bool, child: AnyElement) -> Self {
        Self { id: id.into(), group: group.into(), shown, child, on_reach: None }
    }

    /// Told where it is as the keyboard comes to it.
    pub fn on_reach(mut self, on_reach: Option<OnReach>) -> Self {
        self.on_reach = on_reach;
        self
    }
}

impl RenderOnce for MessageActions {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window.use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let shown = self.shown || focus.contains_focused(window, cx) && window.last_input_was_keyboard();
        div()
            .id((self.id.clone(), "actions"))
            .track_focus(&focus)
            .size_full()
            .flex()
            .items_center()
            .when(!shown, |d| d.opacity(0.).group_hover(self.group, |s| s.opacity(1.)))
            .child(Reached::new(self.id, self.child, self.on_reach))
    }
}

/// What a bot did by itself that needs nobody, in one line where it happened, which opens under it.
/// Several in a row are one line that counts them (`count`), with the last one's words.
#[derive(IntoElement)]
pub struct QuietLine {
    id: ElementId,
    count: Option<SharedString>,
    words: SharedString,
    time: SharedString,
    listed: bool,
    alone: bool,
    open: bool,
    on_click: OnClick,
}

type OnClick = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

impl QuietLine {
    pub fn new(id: impl Into<ElementId>, words: impl Into<SharedString>, time: impl Into<SharedString>, open: bool, on_click: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { id: id.into(), count: None, words: words.into(), time: time.into(), listed: false, alone: false, open, on_click: std::rc::Rc::new(on_click) }
    }

    /// Before its words, and alone while it's open: what's under it says the rest.
    pub fn count(mut self, count: impl Into<SharedString>) -> Self {
        self.count = Some(count.into());
        self
    }

    /// Its count only while it's open: it's just the one.
    pub fn uncounted(mut self) -> Self {
        self.alone = true;
        self
    }

    /// One of those a counted line opened: by its time, and the same line open or not.
    pub fn listed(mut self) -> Self {
        self.listed = true;
        self
    }

}

/// What a bot has a part in elsewhere, in one line where it began: its name, what goes on there
/// now, and › to open it.
#[derive(IntoElement)]
pub struct PlaceLine {
    id: ElementId,
    mark: AnyElement,
    name: SharedString,
    says: SharedString,
    on_click: OnClick,
}

impl PlaceLine {
    /// `says`: none while it isn't known.
    pub fn new(id: impl Into<ElementId>, mark: AnyElement, name: impl Into<SharedString>, says: Option<SharedString>, on_click: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { id: id.into(), mark, name: name.into(), says: says.unwrap_or_default(), on_click: std::rc::Rc::new(on_click) }
    }
}

impl RenderOnce for PlaceLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let said = if self.says.is_empty() { self.name.clone() } else { format!("{}, {}", self.name, self.says).into() };
        let row = quiet_row(div().id(self.id).debug_selector(move || selector), said, self.on_click, cx);
        // (Where it's narrow the name gives way first.)
        row.child(div().flex_none().flex().justify_center().w(IconSize::XSmall.pixels()).child(self.mark))
            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(self.name))
            .when(!self.says.is_empty(), |d| d.child(div().flex_none().text_color(c.text_faint).child("·")).child(div().flex_none().max_w(relative(0.6)).truncate().child(self.says)))
            .child(OpensMark::new().small())
    }
}

/// A quiet line across a bot's column, pressed anywhere on it.
fn quiet_row(row: Stateful<Div>, said: SharedString, click: OnClick, cx: &App) -> Stateful<Div> {
    let c = &cx.theme().colors;
    let (accent, wash) = (c.accent, c.hover);
    row.role(Role::Button)
        .aria_label(said)
        .min_h(scaled(px(28.)))
        .min_w_0()
        .mx(-space::S1_5)
        .px(space::S1_5)
        .rounded(radius::SMALL)
        .flex()
        .items_center()
        .gap(space::S2)
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .cursor_pointer()
        .tab_index(0)
        .hover(move |s| s.bg(wash))
        .focus_visible(move |s| line_focus(s, accent, wash))
        // (A press leaves the keyboard where it was.)
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |_, window, cx| click(window, cx))
}

impl RenderOnce for QuietLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let whole = self.listed || !self.open;
        let count = self.count.filter(|_| !self.listed && (self.open || !self.alone));
        let said = [count.clone(), whole.then(|| self.words.clone()), whole.then(|| self.time.clone())].into_iter().flatten().filter(|said| !said.is_empty()).collect::<Vec<_>>().join(", ");
        let time = whole.then(|| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(self.time));
        let (before, after) = if self.listed { (time, None) } else { (None, time) };
        let row = quiet_row(div().id(self.id).debug_selector(move || selector), said.into(), self.on_click, cx).aria_expanded(self.open);
        row.children(before)
            .children(count.map(|count| div().flex_none().font_weight(FontWeight::MEDIUM).child(count)))
            .child(div().flex_1().min_w_0().truncate().when(whole, |d| d.child(self.words)))
            .children(after)
            .child(Disclosure::new(self.open).vertical())
    }
}
