//! Alternate storefronts for the stand-in app and shots. All three use the same
//! account, billing switch, quantity controls and payment path as Plans.
use super::{Choice, HEADLINE, Held, PlansView};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, InteractiveElement as _, IntoElement, ParentElement, SharedString, StatefulInteractiveElement as _, Styled, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::plans::{Availability, PlanOffer};
use kuvo_ui::{ActiveTheme as _, ButtonStyle, Card, Display, StyledType as _, TypeSize, option_card::radio, selectable_column_row, theme::space};

#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    Compare,
    Split,
    Expand,
}

fn stack() -> Div {
    div().flex().flex_col().min_w_0()
}

fn headline(cx: &App) -> Div {
    stack()
        .debug_selector(|| "plans-headline".into())
        .text_display(Display::Headline)
        .text_color(cx.theme().colors.text)
        .children(HEADLINE.map(|line| div().child(line)))
}

fn description(plan: &PlanOffer, cx: &App) -> Div {
    let c = &cx.theme().colors;
    stack()
        .gap(space::S2)
        .text_ui(TypeSize::Body)
        .text_color(c.text_muted)
        .children(plan.pitch.clone().map(|pitch| div().child(pitch)))
        .children(plan.note.clone().filter(|_| plan.includes_licence).map(|note| div().medium().text_color(c.text).child(note)))
}

fn hardware(plan: &PlanOffer, prominent: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div().flex().flex_wrap().gap(if prominent { space::S10 } else { space::S6 }).children(plan.shown.iter().flat_map(|shown| &shown.specs).map(|spec| {
        stack()
            .gap(space::S1)
            .child(
                div()
                    .map(|d| {
                        if prominent {
                            d.text_display(Display::Price).text_color(c.accent_text)
                        } else {
                            d.text_ui(TypeSize::Title).semibold().tabular().text_color(c.text)
                        }
                    })
                    .child(spec.value.clone()),
            )
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(spec.label.clone()))
    }))
}

impl PlansView {
    pub(super) fn workshop(&mut self, direction: Direction, offers: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let licence = account.licence_now() == Held::None;
        let rented = account.sandboxes().len();
        let selected = match &self.choice {
            Some(Choice::Plan(id)) => offers.plan(id),
            _ => None,
        };
        let Some(plan) = selected.or_else(|| offers.plans.iter().find(|p| p.recommended)).or_else(|| offers.plans.first()) else {
            return kuvo_ui::Empty::new("plans-none", "No plans available").quiet().into_any_element();
        };
        let billing = self.billing_pill(offers.saving.clone(), cx);
        let buy = self.buy_row(plan, offers, offers.room, None, ButtonStyle::Accent, cx);
        let terms = if plan.price.launch_price { "Launch prices stay yours while you’re subscribed. Prices before tax." } else { "Prices before tax." };
        let status = if !offers.open() {
            Some("Sales are paused.".to_string())
        } else if offers.room == Some(0) {
            Some(format!("You have the most sandboxes an account can rent ({rented})."))
        } else {
            None
        };
        let order = stack()
            .gap(space::S3)
            .children(
                plan.shown
                    .as_ref()
                    .filter(|_| offers.open() && plan.available)
                    .map(|shown| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(shown.billed(self.billing).under.clone())),
            )
            .children(status.map(|line| div().text_ui(TypeSize::Small).text_color(c.text).child(line)))
            .child(buy)
            .children(self.problem_line());
        let body = match direction {
            Direction::Compare => self.compare(offers, plan, billing, order, cx),
            Direction::Split => self.split(offers, plan, billing, order, cx),
            Direction::Expand => self.expand(offers, plan, billing, order, cx),
        };
        let compact = direction == Direction::Split && self.narrow();
        let width = match direction {
            Direction::Compare => px(840.),
            Direction::Split => px(940.),
            Direction::Expand => px(680.),
        };
        stack()
            .w_full()
            .relative()
            .items_center()
            .pt(if compact { space::S5 } else { space::S10 })
            .child(self.measure())
            .child(
                stack()
                    .w_full()
                    .max_w(width)
                    .gap(if compact { space::S3 } else { space::S4 })
                    .child(body)
                    .child(div().text_center().text_ui(TypeSize::Small).text_color(c.text_muted).child(terms))
                    .children(licence.then(|| {
                        div().when(!compact, |d| d.pt(space::S4)).child(self.licence_line(offers, "Use Kuvo for work on computers you already have.", cx))
                    })),
            )
            .into_any_element()
    }

    fn picker(&self, plan: &PlanOffer, picked: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let id = plan.id.clone();
        let selector = format!("plans-tier-{id}");
        selectable_column_row(SharedString::from(selector.clone()), picked, cx)
            .debug_selector(move || selector)
            .tab_index(0)
            .h_auto()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(Some(Choice::Plan(id.clone())), cx)))
    }

    /// One set of hardware labels for all three sizes. Align by name, even if
    /// some plans are missing a specification.
    fn compare(&self, offers: &Availability, plan: &PlanOffer, billing: AnyElement, order: Div, cx: &mut Context<Self>) -> Div {
        let c = cx.theme().colors.clone();
        let (fill, selected_ink) = cx.theme().comparison_selection();
        let mut labels: Vec<&str> = Vec::new();
        for spec in offers.plans.iter().flat_map(|p| p.shown.iter()).flat_map(|s| &s.specs) {
            if !labels.contains(&spec.label.as_str()) {
                labels.push(&spec.label);
            }
        }
        let axis = stack()
            .flex_none()
            .px(space::S3)
            .pb(space::S5)
            .gap(space::S4)
            .text_ui(TypeSize::Body)
            .text_color(c.text_muted)
            .children(labels.iter().map(|label| div().child(label.to_string())))
            .child(div().child("Licence"));
        let columns = offers
            .plans
            .iter()
            .map(|offer| {
                let picked = offer.id == plan.id;
                let ink = if picked { selected_ink } else { c.text };
                let price = offer.shown.as_ref().map(|s| s.billed(self.billing));
                let name = if offers.open() && !offer.available { format!("{} (sold out)", offer.price.name) } else { offer.price.name.clone() };
                self.picker(offer, picked, cx).flex_1().min_w_0().px(px(0.)).child(
                    stack()
                        .w_full()
                        .items_center()
                        .py(space::S5)
                        .gap(space::S4)
                        .when(picked, |d| d.bg(fill).rounded(kuvo_ui::theme::radius::NAV))
                        .text_color(ink)
                        .text_ui(TypeSize::Body)
                        .child(div().flex().items_center().gap(space::S2).child(radio(picked, c.accent, cx)).child(div().semibold().child(name)))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(space::S1)
                                .children(price.map(|p| div().text_display(Display::Price).child(p.price.clone())))
                                .children(price.map(|p| div().text_ui(TypeSize::Small).child(p.per.clone()))),
                        )
                        .children(labels.iter().map(|label| {
                            let value = offer.shown.iter().flat_map(|s| &s.specs).find(|s| s.label == *label);
                            div().h(TypeSize::Body.line_height()).medium().tabular().children(value.map(|s| s.value.clone()))
                        }))
                        .child(div().medium().child(if offer.includes_licence { "Work included" } else { "Personal only" })),
                )
            })
            .collect::<Vec<_>>();
        let matrix = div().flex().items_end().gap(space::S2).child(axis).children(columns);
        let bottom = div()
            .flex()
            .flex_wrap()
            .gap(space::S6)
            .items_center()
            .py(space::S2)
            .child(description(plan, cx).flex_1().min_w(px(210.)))
            .child(order.flex_1().min_w(px(240.)).max_w(px(320.)));
        stack()
            .gap(space::S8)
            .child(div().flex().flex_wrap().items_end().justify_between().gap(space::S5).child(headline(cx)).child(billing))
            .child(Card::new().child(matrix).child(bottom))
    }

    fn option(&self, offers: &Availability, offer: &PlanOffer, picked: bool, large: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = cx.theme().colors.clone();
        let price = offer.shown.as_ref().map(|s| s.billed(self.billing));
        let inline = large || self.narrow();
        let licence = if offer.includes_licence { "Work licence included".to_string() } else { offer.note.clone().unwrap_or_else(|| "Personal only".into()) };
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .map(|d| if inline { d.items_center().gap(space::S4) } else { d.flex_col().gap(space::S0_5) })
            .child(
                div()
                    .when(inline, |d| d.min_w(kuvo_ui::theme::scaled(if large { px(84.) } else { px(52.) })))
                    .text_ui(if large { TypeSize::Title } else { TypeSize::Body })
                    .medium()
                    .text_color(c.text)
                    .child(offer.price.name.clone()),
            )
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(licence));
        self.picker(offer, picked && !large, cx)
            .w_full()
            .py(if large { space::S4 } else { space::S3 })
            .gap(space::S3)
            .child(radio(picked, c.accent, cx))
            .child(title)
            .when(offers.open() && !offer.available, |d| d.child(div().text_color(c.text_muted).child("Sold out")))
            .children(price.map(|p| {
                div()
                    .flex()
                    .items_baseline()
                    .gap(space::S1)
                    .child(div().text_ui(if large { TypeSize::Title } else { TypeSize::Body }).semibold().tabular().text_color(c.text).child(p.price.clone()))
                    .child(div().text_color(c.text_muted).child(p.per.clone()))
            }))
    }

    /// The machine on the left, the order on the right.
    fn split(&self, offers: &Availability, plan: &PlanOffer, billing: AnyElement, order: Div, cx: &mut Context<Self>) -> Div {
        let options = offers.plans.iter().map(|offer| self.option(offers, offer, offer.id == plan.id, false, cx));
        let chooser = Card::new()
            .when(self.narrow(), |card| card.dense())
            .child(stack().gap(space::S3).child(div().flex().justify_center().child(billing)).child(stack().gap(space::S1).children(options)))
            .child(order);
        let narrow = self.narrow();
        let gap = if narrow { space::S3 } else { space::S5 };
        let here = if self.here_mac { "your Mac" } else { "this computer" };
        let pitch = format!("Kuvo runs a Linux computer for you. Your bots stay on schedule while {here} sleeps, and big builds don’t slow it down.");
        let intro = stack().gap(space::S2).child(headline(cx)).child(div().text_ui(TypeSize::Body).text_color(cx.theme().colors.text_muted).child(pitch));
        let specs = div()
            .flex()
            .gap(gap)
            .map(|d| if narrow { d.items_center() } else { d.flex_col() })
            .child(description(plan, cx).when(narrow, |d| d.flex_1()))
            .child(hardware(plan, true, cx).flex_none());
        let details =
            stack().min_w(px(300.)).map(|d| if narrow { d.w_full() } else { d.flex_1() }).gap(gap).child(intro).child(self.scene(true, cx)).child(specs);
        div()
            .flex()
            .items_center()
            .gap(gap)
            .when(self.narrow(), |d| d.flex_col().items_start())
            .child(details)
            .child(div().flex_none().map(|d| if self.narrow() { d.w_full() } else { d.w(px(348.)) }).child(chooser))
    }

    /// The active size opens in place, keeping each licence and rate in view.
    fn expand(&self, offers: &Availability, plan: &PlanOffer, billing: AnyElement, order: Div, cx: &mut Context<Self>) -> Div {
        let mut order = Some(order);
        let mut list = stack().gap(space::S3);
        for offer in &offers.plans {
            let picked = offer.id == plan.id;
            let row = self.option(offers, offer, picked, true, cx);
            list = if picked {
                let details = div()
                    .flex()
                    .flex_wrap()
                    .gap(space::S5)
                    .px(space::S3)
                    .py(space::S2)
                    .items_center()
                    .child(stack().flex_1().min_w(px(260.)).gap(space::S4).child(description(plan, cx)).child(hardware(plan, false, cx)))
                    .children(order.take().map(|order| order.flex_1().min_w(px(230.))));
                list.child(Card::new().dense().child(stack().gap(space::S1).child(row).child(details)))
            } else {
                list.child(div().px(space::S5).child(row))
            };
        }
        stack().gap(space::S6).child(headline(cx).text_center()).child(div().flex().justify_center().child(billing)).child(list)
    }
}
