//! A bot's face beside its first line, the actions under a chat message, and the lines
//! that show what a bot has a part in elsewhere.

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, prelude::FluentBuilder as _, div, px, relative,
};

use crate::{
    ButtonSize, IconSize, OpensMark,
    bot::{FaceStage, StagedFace},
    button::line_focus,
    chat_list::{OnReach, Reached},
    theme::{ActiveTheme, StyledType as _, TextRole, TypeSize, radius, scaled, space},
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
    stage: Option<(FaceStage, Pixels)>,
}

impl MessageFace {
    /// The key of the one that acts what happens, on a chat's stage.
    pub const LAST: &str = "last";

    pub fn new(worker: Worker) -> Self {
        Self { worker, size: FACE, stage: None }
    }

    /// It's the chat's last: it acts what happens to its bot, on `stage`, but not under what covers
    /// this much of the chat's end.
    pub fn on(mut self, stage: Option<(FaceStage, Pixels)>) -> Self {
        self.stage = stage;
        self
    }

    /// Beside the first line, without adding a line of its own.
    pub fn beside(self, key: &str) -> Div {
        let selector = format!("face-{key}");
        div().absolute().top_0().left_0().h(TextRole::Reading.line_height()).flex().items_center()
            .child(div().flex_none().debug_selector(move || selector).child(self))
    }

    /// Over its name, in a chat with nothing in it yet.
    pub fn large(mut self) -> Self {
        self.size = LARGE;
        self
    }
}

impl RenderOnce for MessageFace {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (stage, under) = self.stage.unzip();
        StagedFace::new(Self::LAST, self.worker, scaled(px(self.size)), stage).under(under.unwrap_or_default()).plays_along()
    }
}

/// What can be done with a message, under it: there while the pointer is on its `group`, while it's
/// `shown`, and while the keyboard is in it. It never leaves the keyboard's or VoiceOver's way.
#[derive(IntoElement)]
pub struct MessageActions {
    id: ElementId,
    group: SharedString,
    shown: bool,
    less: Pixels,
    child: AnyElement,
    on_reach: Option<OnReach>,
}

impl MessageActions {
    pub fn new(id: impl Into<ElementId>, group: impl Into<SharedString>, shown: bool, child: AnyElement) -> Self {
        Self { id: id.into(), group: group.into(), shown, less: px(0.), child, on_reach: None }
    }

    /// Also reserved while a reply is being written, before the buttons are available.
    pub fn height() -> Pixels {
        ButtonSize::Small.height().max(TypeSize::Caption.line_height()) + space::S1 * 2.
    }

    /// How much less room it leaves between a message and the [`crate::WorkingLine`] under it, or the
    /// answer that comes in that line's place. The buttons' marks just fit in there, their edges reach
    /// a little over it.
    pub fn less_over_line() -> Pixels {
        Self::height() - space::S4
    }

    /// The working line stands right under it, or the answer: [`Self::less_over_line`].
    pub fn over_line(mut self, over: bool) -> Self {
        self.less = if over { Self::less_over_line() } else { px(0.) };
        self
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
            // Always measure the full hit area, with clear space on both sides.
            .w_full()
            .h(Self::height() - self.less)
            .when(self.less == px(0.), |d| d.py(space::S1))
            .flex()
            .items_center()
            .when(!shown, |d| d.opacity(0.).group_hover(self.group, |s| s.opacity(1.)))
            .child(Reached::new(self.id, self.child, self.on_reach))
    }
}

type OnClick = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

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

/// How what an agent changed can be taken back, at the end of its line.
#[derive(Clone)]
pub enum WayBack {
    /// It can't, or not any more.
    None,
    Undo { on: OnClick, pressed: bool },
    Undone,
}

/// What an agent changed at once, in one line: what, in a few words how, and its way back. Pressed, it
/// opens.
#[derive(IntoElement)]
pub struct ChangedLine {
    id: ElementId,
    what: SharedString,
    says: Option<SharedString>,
    back: WayBack,
    failed: Option<SharedString>,
    on_click: OnClick,
    hovered: bool,
}

impl ChangedLine {
    pub fn new(id: impl Into<ElementId>, what: impl Into<SharedString>, says: Option<SharedString>, back: WayBack, on_click: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { id: id.into(), what: what.into(), says, back, failed: None, on_click: std::rc::Rc::new(on_click), hovered: false }
    }

    /// Why it couldn't be taken back.
    pub fn failed(mut self, why: Option<SharedString>) -> Self {
        self.failed = why;
        self
    }

    /// As under the pointer, for a picture of it.
    pub fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }
}

impl RenderOnce for ChangedLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let undo_id = format!("{selector}-undo");
        let dot = || div().flex_none().text_color(c.text_faint).child("·");
        let said = match &self.says { Some(says) => format!("{}, {says}", self.what), None => self.what.to_string() };
        let row = quiet_row(div().id(self.id).debug_selector(move || selector), said.into(), self.on_click, cx);
        let end = match self.back {
            WayBack::None => None,
            WayBack::Undone => Some(div().flex_none().text_color(c.text_faint).child("Undone").into_any_element()),
            WayBack::Undo { on, pressed } => {
                let placed = undo_id.clone();
                Some(div().flex_none().debug_selector(move || placed).child(
                    crate::Button::new(SharedString::from(undo_id), "Undo").ghost().size(crate::ButtonSize::Small).loading(pressed)
                        .on_click(move |_, window, cx| { cx.stop_propagation(); on(window, cx) })).into_any_element())
            }
        };
        let row = row.when(self.hovered, |d| d.bg(c.hover))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(self.what))
            .children(self.says.map(|says| div().min_w_0().flex().gap(space::S2).child(dot()).child(div().min_w_0().truncate().child(says))))
            .children(end.map(|end| div().flex_none().flex().items_center().gap(space::S2).child(dot()).child(end)));
        div().min_w_0().flex().flex_col().child(div().flex().min_w_0().child(row))
            .children(self.failed.map(|why| div().text_ui(TypeSize::Small).text_color(c.danger).child(why)))
    }
}
