//! Where Kuvo offers its computers outside Plans: a card at the foot of the column, shown while
//! sales are open and nothing's rented, gone for good on × or the first rental; and a button of its
//! own beside the rings, which stays.
//!
//! Whether each shows is read from what's certain: the box answers the account's routes, its
//! sales are read and open, and the list of your computers is read. Nothing's offered on a guess.

use gpui::{AnyElement, App, ClickEvent, IntoElement, ParentElement, Styled, Window, div};
use kuvo_box::areas::Computer;
use kuvo_ui::{
    ActiveTheme as _, IconName, IconSize, StyledType as _, TypeSize,
    button::{Button, ButtonSize},
    theme::space,
};

use super::Account;
use crate::areas::Reading;

/// Whether any of your computers is one from Kuvo, where the list of them is read.
fn any_rented(computers: &Reading<Vec<Computer>>) -> Option<bool> {
    let Reading::Ready(computers) = computers else { return None };
    Some(computers.iter().any(|computer| computer.sandbox.is_some()))
}

/// Whether nothing's rented, as the account and the list of your computers say.
fn none_rented(account: &Account, computers: &Reading<Vec<Computer>>) -> bool {
    let known = !account.signed_in() || matches!(account.billing, Reading::Ready(()));
    account.supported && known && any_rented(computers) == Some(false) && matches!(account.availability, Reading::Ready(_)) && account.sandboxes().is_empty()
}

/// Whether the column's foot has the way to them: where the box rents computers, once something's
/// rented, or once the account is read and nothing is (Plans still says what's coming while sales
/// are paused).
pub fn rents(account: &Account, computers: &Reading<Vec<Computer>>) -> bool {
    account.supported && any_rented(computers) == Some(true) || none_rented(account, computers)
}

/// Whether the card at the column's foot shows: sales read open with a price, nothing rented in
/// the read list of yours (or the account's), and it wasn't closed.
pub fn foot_offered(account: &Account, computers: &Reading<Vec<Computer>>, closed: bool) -> bool {
    !closed && account.on_sale() && none_rented(account, computers) && account.from_price().is_some()
}

/// The card at the column's foot: the promise, the lowest price, See Plans, and × for good.
pub fn foot_card(from: &str, plans: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let close = Button::icon_only("promo-card-close", IconName::Close, "Don’t show this again").ghost().size(ButtonSize::Small).icon_size(IconSize::XSmall).on_click(close);
    // (Warm-edged: the accent's edge, as the card to look at first.)
    let card = kuvo_ui::Card::new().featured(true).dense().selector("promo-card").child(
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).medium().text_color(c.text).child("Bots that never stop"))
                    .child(close),
            )
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("A computer from Kuvo keeps them working while your laptop sleeps, with room for heavy work."))
            .child(
                div()
                    .pt(space::S1)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("From {from}")))
                    .child(Button::new("promo-card-plans", "See Plans").accent().size(ButtonSize::Small).opens().on_click(plans)),
            ),
    );
    div().flex_none().p(space::S2).child(card).into_any_element()
}
