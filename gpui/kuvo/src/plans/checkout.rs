//! Order details for sign-in and the handoff between Kuvo and browser checkout.

use gpui::{AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, img};
use kuvo_ui::{
    ActiveTheme as _, AvatarFrame, Divider, Icon, IconName, IconSize, ListRow, Modal, ModalWidth, StyledType as _,
    TextRole, TextRow, TypeSize, icon::kuvo_mark, theme::{MEDIUM, space},
};

/// What's being bought: "2 × Medium sandbox", its price ("$98 a month") and what comes with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub what: SharedString,
    pub price: SharedString,
    pub line: Option<SharedString>,
}

/// Who takes the payment, under the order when signing in first.
const PAYMENT: &str = "Payment opens in your browser through Creem; Kuvo never sees your card.";

/// The order, as a row, and who takes the payment under it.
pub fn order(order: &Order, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let row = ListRow::new("checkout-order", order.what.clone())
        .selector("checkout-order")
        .in_card(true, true)
        .end_slot(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(order.price.clone()));
    let row = match &order.line {
        Some(line) => row.description(line.clone()),
        None => row,
    };
    div().flex().flex_col().gap(space::S2).child(row).child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(PAYMENT)).into_any_element()
}

/// The browser and Kuvo stay in place as the spinner between them becomes the outcome.
pub(super) fn handoff(title: &'static str, detail: impl Into<SharedString>, status: impl IntoElement, order: Option<Order>, cx: &App) -> Modal {
    let detail: SharedString = detail.into();
    let theme = cx.theme();
    let c = &theme.colors;
    let line = || Divider::horizontal().strong().w(space::S6);
    let transfer = div()
        .flex().justify_center().items_center().gap(space::S2)
        .child(AvatarFrame::new(space::S10).edge().selector("checkout-browser")
            .child(Icon::new(IconName::Globe).size(IconSize::XLarge).color(c.text)))
        .child(line())
        .child(status)
        .child(line())
        .child(AvatarFrame::new(space::S10).edge().selector("checkout-kuvo")
            .child(img(kuvo_mark(theme.appearance)).size(IconSize::XLarge.pixels())));
    let heading = div()
        .flex().flex_col().gap(space::S1).text_center().pb(space::S2)
        .child(div().debug_selector(move || format!("plans-paying-{title}")).text_role(TextRole::PaneTitle).child(title))
        .child(div().debug_selector({ let detail = detail.clone(); move || format!("checkout-says-{detail}") }).text_ui(TypeSize::Small).text_color(c.text_muted).child(detail));
    let modal = Modal::new("plans-paying", title).title_inside().width(ModalWidth::Medium).occlude()
        .max_h_full().overflow_y_scroll().child(transfer).child(heading);
    let Some(order) = order else { return modal };
    let summary = div()
        .flex().flex_col().gap(space::S1)
        .child(TextRow::wrapping("checkout-order", order.what).debug_selector("checkout-order")
            .text_size(TypeSize::Body).font_weight(MEDIUM)
            .trailing(div().tabular().child(order.price)))
        .children(order.line.map(|line| div().debug_selector({ let line = line.clone(); move || format!("checkout-line-{line}") }).text_ui(TypeSize::Small).text_color(c.text_muted).child(line)));
    modal.child(Divider::horizontal()).child(summary).child(Divider::horizontal())
}

pub(super) fn privacy(cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .flex().items_center().gap(space::S1_5).text_ui(TypeSize::Caption).text_color(c.text_muted)
        .child(Icon::new(IconName::Lock).size(IconSize::XSmall).color(c.icon))
        .child(div().debug_selector(|| "checkout-privacy".into()).flex_1().min_w_0()
            .child("Creem handles payment. Kuvo never sees your card."))
}

/// While the account can't be reached: nothing's lost by it.
pub(super) fn unheard_line(cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .flex().items_start().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.warning_text)
        .child(Icon::new(IconName::Warning).size(IconSize::XSmall).color(c.warning))
        .child(div().debug_selector(|| "checkout-unheard".into()).flex_1().min_w_0()
            .child("Kuvo can’t check your payment right now and keeps trying. If you pay, it counts."))
}
