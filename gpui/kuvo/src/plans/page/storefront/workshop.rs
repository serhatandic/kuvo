//! Plans workshop for the stand-in app. Each offer goes straight to checkout
//! with its own quantity. The billing period is shared across the comparison.
use super::{HEADLINE, Held, PlansView};
use gpui::{AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_box::plans::{Availability, PlanOffer};
use kuvo_ui::{ActiveTheme as _, ButtonStyle, Card, Display, Divider, StyledType as _, TypeSize, small::point, theme::space};

#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    Columns,
    Cards,
}

fn stack() -> Div {
    div().flex().flex_col().min_w_0()
}

fn hardware(plan: &PlanOffer, cards: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    if cards {
        return div().flex().flex_wrap().justify_between().gap(space::S1).children(plan.shown.iter().flat_map(|s| &s.specs).map(|spec| {
            stack()
                .items_center()
                .gap(space::S0_5)
                .child(div().text_ui(TypeSize::Body).semibold().tabular().text_color(c.text).child(spec.value.clone()))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(spec.label.clone()))
        }));
    }
    stack().gap(space::S1).children(plan.shown.iter().flat_map(|s| &s.specs).map(|s| {
        div()
            .flex()
            .justify_between()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .child(div().text_color(c.text_muted).child(s.label.clone()))
            .child(div().text_color(c.text).medium().tabular().child(s.value.clone()))
    }))
}

/// The first benefit on upgrade plans names the plan it builds on.
/// Keep the licence visible even when it comes from the preceding plan.
fn benefits(plan: &PlanOffer, narrow: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let mut points = plan.points.iter().peekable();
    let inherits = points.next_if(|line| line.starts_with("Everything in "));
    let licence = "Work licence included";
    let extra = plan.includes_licence && !plan.points.iter().any(|p| p == licence);
    stack()
        .gap(if narrow { space::S2 } else { space::S3 })
        .children(inherits.map(|words| div().text_ui(TypeSize::Small).semibold().text_color(c.text).child(words.clone())))
        .children(points.map(|words| point(words.clone(), false, cx)))
        .when(extra, |d| d.child(point(licence, false, cx)))
        .children(plan.note.clone().map(|note| div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(note)))
}

impl PlansView {
    pub(super) fn workshop(&mut self, direction: Direction, offers: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let licence = account.licence_now() == Held::None;
        let rented = account.sandboxes().len();
        let cards = direction == Direction::Cards;
        let narrow = self.narrow();
        let width = self.width.get();
        let single = width > px(0.) && width < px(600.);
        let gap = if narrow { space::S3 } else { space::S6 };
        let headline = stack()
            .debug_selector(|| "plans-headline".into())
            .text_display(Display::Headline)
            .text_color(c.text)
            .when(cards, |d| d.text_center())
            .children(HEADLINE.map(|line| div().child(line)));
        let header = div()
            .flex()
            .gap(space::S4)
            .map(|d| if cards { d.flex_col().items_center() } else { d.flex_wrap().justify_between().items_end() })
            .child(headline)
            .child(self.billing_pill(offers.saving.clone(), cx));
        let status = if !offers.open() {
            Some("Sales are paused. Choose a plan to get an email when it’s available.".to_owned())
        } else if offers.room == Some(0) {
            Some(format!("You have the most sandboxes an account can rent ({rented})."))
        } else {
            None
        };
        // Show common terms once. Annual equivalents still sit with their own rate.
        let shared = offers.plans.first().and_then(|plan| plan.shown.as_ref()).map(|s| &s.billed(self.billing).under).filter(|words| {
            offers.open() && !words.is_empty() && offers.plans.iter().all(|plan| plan.shown.as_ref().is_some_and(|s| s.billed(self.billing).under == **words))
        });
        let mut tiers = div().flex().items_stretch().gap(gap).when(single, |d| d.flex_col());
        for (i, plan) in offers.plans.iter().enumerate() {
            if i > 0 && !cards {
                tiers = if single { tiers.child(Divider::horizontal()) } else { tiers.child(Divider::vertical().full()) };
            }
            let selector = format!("plans-tier-{}", plan.id);
            let tier = self.offer(direction, plan, offers, single, shared.is_some(), cx);
            tiers = tiers.child(stack().debug_selector(move || selector).when(!single, |d| d.flex_1()).child(tier));
        }
        let launch = offers.plans.iter().any(|plan| plan.price.launch_price);
        let terms = if launch { "Launch prices stay yours while you’re subscribed. Prices before tax." } else { "Prices before tax." };
        let terms = shared.map_or_else(|| terms.to_owned(), |words| format!("{words}. {terms}"));
        stack()
            .w_full()
            .relative()
            .pt(if narrow || cards { space::S6 } else { space::S10 })
            .gap(if narrow {
                space::S4
            } else if cards {
                space::S6
            } else {
                space::S10
            })
            .child(self.measure())
            .child(header)
            .children(status.map(|line| div().text_ui(TypeSize::Body).text_color(c.text_muted).when(cards, |d| d.text_center()).child(line)))
            .child(
                stack()
                    .gap(if narrow { space::S3 } else { space::S5 })
                    .child(tiers)
                    .children(self.problem_line())
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).when(cards, |d| d.text_center()).child(terms)),
            )
            .children(licence.then(|| self.licence_line(offers, "Use Kuvo for work on computers you already have.", cx)))
            .into_any_element()
    }

    fn offer(&mut self, direction: Direction, plan: &PlanOffer, offers: &Availability, single: bool, shared: bool, cx: &mut Context<Self>) -> AnyElement {
        let cards = direction == Direction::Cards;
        let narrow = self.narrow();
        let c = cx.theme().colors.clone();
        let sold_out = offers.open() && !plan.available;
        let billed = plan.shown.as_ref().map(|s| s.billed(self.billing));
        let style = if cards { ButtonStyle::Accent } else { ButtonStyle::Primary };
        let order = self.buy_row(plan, offers, offers.room, None, style, cx);
        let lines = if single {
            1.
        } else if narrow {
            4.
        } else {
            3.
        };
        let pitch = if narrow || cards { TypeSize::Small } else { TypeSize::Body };
        let name = stack()
            .gap(space::S2)
            .when(cards, |d| d.text_center())
            .child(div().text_ui(TypeSize::Title).semibold().text_color(c.text).child(plan.price.name.clone()))
            .child(div().text_ui(pitch).text_color(c.text_muted).min_h(pitch.line_height() * lines).children(plan.pitch.clone()));
        let rate = billed.map(|b| {
            stack()
                .gap(space::S1)
                .when(cards, |d| d.items_center())
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(space::S1)
                        .child(div().text_display(Display::Price).text_color(c.text).child(b.price.clone()))
                        .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(b.per.clone())),
                )
                .when(sold_out, |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Sold out")))
                .when(offers.open() && plan.available && !shared, |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(b.under.clone())))
        });
        let top = stack().gap(if narrow && cards { space::S3 } else { space::S4 }).child(name).children(rate).child(order);
        let points = benefits(plan, narrow, cx);
        let specs = hardware(plan, cards, cx);
        if cards {
            let pad = if narrow { space::S2 } else { space::S5 };
            Card::new()
                .fills()
                .flush_with_inset(pad)
                .child(stack().px(pad).py(if narrow { space::S3 } else { space::S5 }).child(top))
                .child(stack().px(pad).py(if narrow { space::S3 } else { space::S5 }).gap(space::S5).child(specs).child(points))
                .into_any_element()
        } else {
            stack().gap(space::S5).flex_grow(1.).child(top).child(Divider::horizontal()).child(points.flex_grow(1.)).child(specs).into_any_element()
        }
    }
}
