//! [`Toast`]: what was just done, said over the foot of the view it was done in, with the one way
//! back from it (Undo). For something that needs no asking first because it can be taken back. It
//! goes by itself: whoever shows it takes it away after [`TOAST_STAYS`].
//!
//! What went wrong isn't one: that stays, where it happened ([`crate::Notice`]).

use std::time::Duration;

use gpui::{App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, deferred, div, prelude::FluentBuilder as _, px};

use crate::{
    button::{Button, ButtonSize},
    motion::{Direction, MotionExt as _},
    popover::Raised as _,
    theme::{ActiveTheme as _, StyledType as _, TypeSize, space},
};

/// Long enough to read it and to change one's mind.
pub const TOAST_STAYS: Duration = Duration::from_secs(8);

#[derive(IntoElement)]
pub struct Toast {
    id: SharedString,
    words: SharedString,
    action: Option<Button>,
}

impl Toast {
    /// `words`: what was done ("Removed “How we ship”"). Its id is its own for each time, so a new
    /// one comes in as one.
    pub fn new(id: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), words: words.into(), action: None }
    }

    /// The way back from it, a small ghost button.
    pub fn action(mut self, button: Button) -> Self {
        self.action = Some(button);
        self
    }
}

impl RenderOnce for Toast {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selector = self.id.to_string();
        let card = div()
            .id(self.id)
            .debug_selector(move || selector)
            .occlude()
            .max_w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .popover_shell(cx)
            .py(space::S1_5)
            .pl(px(14.))
            .pr(if self.action.is_some() { space::S1_5 } else { px(14.) })
            .text_ui(TypeSize::Small)
            .text_color(cx.theme().colors.text)
            .child(div().debug_selector({ let words = self.words.clone(); move || format!("toast-{words}") }).min_w_0().line_clamp(3).text_ellipsis().child(self.words))
            .when_some(self.action, |d, action| d.child(div().flex_none().child(action.ghost().size(ButtonSize::Small))))
            .animate_in(Direction::FromBottom, true);
        deferred(div().absolute().bottom(space::S5).left_0().right_0().px(space::S6).flex().justify_center().child(card))
    }
}
