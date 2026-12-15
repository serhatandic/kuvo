//! What's being bought, said the same way on both of paying's dialogs (signing in first, then the
//! wait while checkout is open in the browser): the order as a row at the top, and under it who
//! takes the payment.

use gpui::{AnyElement, App, IntoElement, ParentElement, SharedString, Styled, div};
use kuvo_ui::{ActiveTheme as _, ListRow, StyledType as _, TypeSize, theme::space};

/// What's being bought: "Medium × 2", its price ("$98 a month") and what comes with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub what: SharedString,
    pub price: SharedString,
    pub line: Option<SharedString>,
}

/// Who takes the payment, said under the order on either dialog.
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
