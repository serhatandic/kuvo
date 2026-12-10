//! The quiet offer at the sidebar's foot (#5112): with no sandbox rented, "Sandboxes · Rent a
//! computer that's ready whenever you are. From $19 a month.", which opens Plans. Once you rent one, it's gone:
//! sandboxes are simply computers, listed where computers are (the user, 12-02).

use gpui::{AnyElement, App, ClickEvent, IntoElement, ParentElement, Styled, Window, div};
use kuvo_ui::{ListRow, RowSpacing, theme::space};

use super::Account;

/// Whether the offer shows: the box holds the account, its plans are read and on sale, and
/// nothing's rented.
pub fn offered(account: &Account, any_sandbox: bool) -> bool {
    account.supported && !any_sandbox && account.sandboxes().is_empty() && account.from_price().is_some() && account.on_sale()
}

pub fn card(account: &Account, open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, _cx: &App) -> AnyElement {
    let line = match account.from_price() {
        Some(price) => format!("Rent a computer that’s ready whenever you are. From {price}."),
        None => "Rent a computer that’s ready whenever you are.".into(),
    };
    div()
        .flex_none()
        .p(space::S2)
        .child(ListRow::new("plans-card", "Sandboxes").description(line).spacing(RowSpacing::Dense).in_card(true, true).opens(open))
        .into_any_element()
}
