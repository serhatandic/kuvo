//! Where Kuvo offers its computers outside Plans: a card at the foot of the sidebar, shown while
//! sales are open and nothing's rented, gone for good on × or the first rental; and a button in the
//! rail between Help and Settings that stays once something's rented, with its card on hover:
//! the offer before, your computers from Kuvo after.
//!
//! Whether each shows is read from what's certain: the box answers the account's routes, its
//! sales are read and open, and the list of your computers is read. Nothing's offered on a guess.

use std::rc::Rc;

use gpui::{AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::areas::Computer;
use kuvo_ui::popover::{CARD_WIDTH, ROW_SIDE};
use kuvo_ui::{
    ActiveTheme as _, IconName, IconSize, NavRow, PopoverCard, Raised as _, StatusDot, StyledType as _, TypeSize,
    button::{Button, ButtonSize},
    small::spinner,
    theme::{radius, space},
};

use super::Account;
use crate::areas::Reading;
use crate::computers::{DotTone, Mark};

type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// One of your computers from Kuvo, in the rail's card: its key and name, and how it stands where
/// that needs saying (as Settings' sidebar says it).
#[derive(Clone, Debug, PartialEq)]
pub struct Rented {
    pub key: String,
    pub name: String,
    pub standing: Option<(String, Mark)>,
}

/// What the rail's button offers.
#[derive(Clone, Debug, PartialEq)]
pub enum Rail {
    /// Nothing rented yet: the offer; `from`, the lowest price.
    Offer { from: Option<String> },
    /// Yours, and Add Another while there's room and sales are open.
    Owned { rented: Vec<Rented>, more: bool },
}

/// The rented computers in the list of yours, where it's read.
fn rented(computers: &Reading<Vec<Computer>>) -> Option<Vec<Rented>> {
    let Reading::Ready(computers) = computers else { return None };
    Some(
        computers
            .iter()
            .filter(|computer| computer.sandbox.is_some())
            .map(|computer| Rented { key: computer.key.clone(), name: computer.name.clone(), standing: crate::computers::standing_mark(computer) })
            .collect(),
    )
}

/// What the rail's button offers, if it shows: where the box rents computers, once something's
/// rented (it stays), or once the account is read and nothing is (Plans still says what's coming
/// while sales are paused).
pub fn rail(account: &Account, computers: &Reading<Vec<Computer>>) -> Option<Rail> {
    if !account.supported {
        return None;
    }
    let rented = rented(computers)?;
    if !rented.is_empty() {
        let limit = match &account.availability {
            Reading::Ready(availability) => availability.sandbox_limit,
            _ => None,
        };
        let more = account.on_sale() && limit.is_none_or(|limit| (rented.len() as u32) < limit);
        return Some(Rail::Owned { rented, more });
    }
    (matches!(account.availability, Reading::Ready(_)) && account.sandboxes().is_empty()).then(|| Rail::Offer { from: account.from_price() })
}

/// Whether the card at the sidebar's foot shows: sales read open with a price, nothing rented in
/// the read list of yours (or the account's), and it wasn't closed.
pub fn foot_offered(account: &Account, computers: &Reading<Vec<Computer>>, closed: bool) -> bool {
    !closed && account.on_sale() && matches!(rail(account, computers), Some(Rail::Offer { from: Some(_) }))
}

/// The card at the sidebar's foot: the promise, the lowest price, See Plans, and × for good.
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

/// The rail's card: the offer before anything's rented, yours after. `plans` opens Plans; `open`
/// a computer's page (by its key).
pub fn rail_card(rail: &Rail, plans: Act, open: Rc<dyn Fn(&str, &mut Window, &mut App)>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    match rail {
        Rail::Offer { from } => {
            // (Two plain points, a title over each.)
            let point = |title: &'static str, line: &'static str| {
                div().w_full().flex().flex_col().child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
            };
            let see = plans.clone();
            PopoverCard::new()
                .width(px(300.))
                .child(
                    div()
                        .debug_selector(|| "rail-kuvo-computers-card".into())
                        .flex()
                        .flex_col()
                        .gap(space::S3)
                        .child(div().flex().flex_col().gap(space::S0_5).child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Computers from Kuvo")).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("A Linux computer Kuvo runs for you, ready in about a minute.")))
                        .child(div().flex().flex_col().gap(space::S2).child(kuvo_ui::Divider::horizontal()).child(point("Overnight runs", "Bots keep working while your laptop sleeps.")).child(point("Heavy work", "Big builds and many agents at once.")))
                        .child(
                            div()
                                .pt(space::S1)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).children(from.as_ref().map(|from| format!("From {from}"))))
                                .child(Button::new("rail-kuvo-computers-plans", "See Plans").accent().size(ButtonSize::Small).opens().on_click(move |_, window, cx| see(window, cx))),
                        ),
                )
                .into_any_element()
        }
        Rail::Owned { rented, more } => {
            let rows = rented.iter().map(|each| {
                let selector = format!("rail-kuvo-rented-{}", each.key);
                let trailing = each.standing.clone().map(|(words, mark)| {
                    let lead: AnyElement = match mark {
                        Mark::Busy => spinner(SharedString::from(format!("{selector}-spin")), IconSize::XSmall, c.text_muted).into_any_element(),
                        Mark::Dot(tone) => StatusDot::new(match tone {
                            DotTone::Away => c.text_faint,
                            DotTone::Accent => c.accent,
                            DotTone::Warning => c.warning,
                        })
                        .into_any_element(),
                    };
                    div().flex().items_center().gap(space::S1_5).child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(words)).child(lead)
                });
                let (open, key) = (open.clone(), each.key.clone());
                let row = NavRow::new(SharedString::from(selector.clone()), each.name.clone()).in_popover().icon(IconName::Cloud).on_click(move |_, window, cx| open(&key, window, cx));
                let row = match trailing {
                    Some(trailing) => row.trailing(trailing),
                    None => row,
                };
                div().debug_selector(move || selector).child(row)
            });
            let add = plans.clone();
            div()
                .debug_selector(|| "rail-kuvo-computers-frame".into())
                .w(CARD_WIDTH)
                .max_w_full()
                .popover_surface(cx)
                .child(
                    div()
                        .debug_selector(|| "rail-kuvo-computers-card".into())
                        .flex()
                        .flex_col()
                        .gap(space::S2)
                        .child(div().mx(ROW_SIDE).pt(ROW_SIDE)
                            .debug_selector(|| "rail-kuvo-computers-title".into())
                            .text_ui(TypeSize::Small).medium().text_color(c.text).child("Your computers from Kuvo"))
                        .child(div().flex().flex_col().children(rows))
                        .when(*more, |d| {
                            d.child(
                                div().flex().flex_col().gap(space::S1).child(kuvo_ui::Divider::horizontal().mx(ROW_SIDE)).child(
                                    Button::new("rail-kuvo-computers-add", "Add Another").ghost().size(ButtonSize::Row).icon(IconName::Plus).full_width().align_start().on_click(move |_, window, cx| add(window, cx)),
                                ),
                            )
                        }),
                )
                .into_any_element()
        }
    }
}

/// The rail's button: a cloud, the size and colour of the rail's others; `open`: its card is.
pub fn rail_button(size: gpui::Pixels, open: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    div()
        .id("rail-kuvo-computers")
        .debug_selector(|| "rail-kuvo-computers".into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(radius::NAV)
        .cursor_pointer()
        .when(open, |d| d.bg(c.selected))
        .hover(|s| s.bg(c.hover))
        .child(kuvo_ui::Icon::new(IconName::Cloud).size(IconSize::Rail).color(if open { c.text } else { c.icon }))
}
