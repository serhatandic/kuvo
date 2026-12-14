//! Plans purchase drafts for shots only. The fixture has room for ten, the last
//! total supplied by the stand-in. No checkout is attached to these controls.

use gpui::{AnyElement, App, Global, IntoElement, ParentElement, SharedString, Styled, div};
use kuvo_box::plans::{Billing, PlanOffer};
use kuvo_ui::{
    ActiveTheme as _, ButtonStyle, Stepper, StyledType as _, TypeSize,
    button::{Button, ButtonSize},
    theme::space,
};

pub enum BuyRow {
    BesideCount,
    OnButton,
    BelowControls,
}

impl Global for BuyRow {}

impl BuyRow {
    pub(crate) fn draw(&self, plan: &PlanOffer, billing: Billing, count: u32, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let name = &plan.price.name;
        let total = plan.shown.as_ref().expect("draft prices").billed(billing).total(count).expect("draft total");
        let short = total.replace(" a month", "/mo").replace(" a year", "/yr");
        let stepper = Stepper::new(SharedString::from(format!("plans-count-{}", plan.id)), count, 1, 10)
            .counted(format!("{name} sandboxes"));
        let label = match self {
            Self::OnButton => format!("Get {name} for {short}"),
            _ => format!("Get {name}"),
        };
        let button = Button::new(SharedString::from(format!("plans-buy-{}", plan.id)), label)
            .style(if plan.recommended { ButtonStyle::Accent } else { ButtonStyle::Secondary })
            .size(ButtonSize::Large)
            .full_width();

        let stack = div().flex().flex_col().gap(space::S2);
        let row = div().flex().items_center().justify_between().gap(space::S2);
        let caption = div().text_ui(TypeSize::Small).text_color(c.text_muted);
        let amount = div().text_ui(TypeSize::Body).semibold().tabular().text_color(c.text);
        match self {
            Self::BesideCount => {
                let price = div().flex().flex_col().items_end().child(caption.child("Total")).child(amount.child(short));
                stack.child(row.child(stepper.large()).child(price)).child(button)
            }
            Self::OnButton => stack.child(row.child(caption.child("Sandboxes")).child(stepper)).child(button),
            Self::BelowControls => {
                let controls = div().flex().items_center().gap(space::S2).child(stepper.large()).child(div().flex_1().min_w_0().child(button));
                stack.child(controls).child(row.child(caption.child("Total")).child(amount.child(total.to_owned())))
            }
        }
        .into_any_element()
    }
}
