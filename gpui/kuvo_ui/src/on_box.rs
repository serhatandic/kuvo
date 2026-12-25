//! [`OnBox`]: the one block on a message box, as wide as it, for every line that stands there: a
//! folded question ([`crate::AskFold`]), what a bot still needs, and the messages waiting their
//! turn. Each is a row of it, one under the other, never a block of its own. The message box
//! covers its foot. What takes more than a line is a card above it, apart.

use gpui::{AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window, div, px};

use crate::theme::{ActiveTheme as _, radius, space};

/// How tall a row is, and how wide the place of the icon at its end.
pub const ROW: Pixels = px(32.);
pub const END: Pixels = px(24.);

#[derive(IntoElement, Default)]
pub struct OnBox {
    rows: Vec<AnyElement>,
}

impl OnBox {
    pub fn new() -> Self {
        Self::default()
    }

    /// None while nothing stands on the box.
    pub fn any(self) -> Option<Self> {
        (!self.rows.is_empty()).then_some(self)
    }
}

impl ParentElement for OnBox {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.rows.extend(elements);
    }
}

/// A row's frame: its height, its sides and its corners.
pub fn row() -> Div {
    div().w_full().min_w_0().min_h(ROW).px(space::S2).flex().items_center().gap(space::S2).rounded(radius::NAV)
}

impl RenderOnce for OnBox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(|| "on-box".into())
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .px(space::S1)
            .pt(space::S1)
            .pb(space::S4)
            .mb(-space::S3)
            .rounded_t(radius::CARD)
            .bg(c.surface.blend(c.sunken.opacity(0.45)))
            .border_1()
            .border_color(c.border)
            .children(self.rows)
    }
}
