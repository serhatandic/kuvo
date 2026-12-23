//! A message of a bot's in its own chat: its face where the message starts, its words in a column
//! beside it, in line with those of the [`crate::WorkingLine`]; and what can be done with it, in a row
//! under it that shows while it's pointed at or the keyboard is in it.

use gpui::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Styled, Window, canvas, prelude::FluentBuilder as _, div, px,
};

use crate::{
    bot::{Face, Look},
    chat_list::{OnReach, Reached},
    theme::{ActiveTheme, scaled},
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
