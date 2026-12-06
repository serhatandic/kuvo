//! The quiet offer at the sidebar's foot (#5112): with no sandbox rented, "Sandboxes · Rent a
//! computer that's ready whenever you are. From $19 a month.", which opens Plans. Once you rent one, it's gone:
//! sandboxes are simply computers, listed where computers are (the user, 12-02).

use gpui::{AnyElement, App, ClickEvent, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, StyledType, TypeSize,
    theme::{radius, space},
};

use super::Account;

/// Whether the offer shows: the box holds the account, its plans are read and on sale, and
/// nothing's rented.
pub fn offered(account: &Account, any_sandbox: bool) -> bool {
    account.supported && !any_sandbox && account.sandboxes().is_empty() && account.from_price().is_some() && account.on_sale()
}

pub fn card(account: &Account, open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let line = match account.from_price() {
        Some(price) => format!("Rent a computer that’s ready whenever you are. From {price}."),
        None => "Rent a computer that’s ready whenever you are.".into(),
    };
    div()
        .flex_none()
        .p(space::S2)
        .child(
            div()
                .id("plans-card")
                .debug_selector(|| "plans-card".into())
                .flex()
                .items_start()
                .gap(space::S2)
                .px(space::S3)
                .py(space::S3)
                .rounded(radius::POPOVER)
                .bg(c.card)
                .border_1()
                .border_color(c.border)
                .cursor_pointer()
                .hover(|d| d.bg(c.hover))
                .on_click(open)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(space::S0_5)
                        .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Sandboxes"))
                        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)),
                )
                .child(div().pt(space::S0_5).child(Icon::new(IconName::ChevronRight).color(c.icon))),
        )
        .into_any_element()
}
