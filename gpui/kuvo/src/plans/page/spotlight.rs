//! Plans as the user picked it (#5586, draft A): one centred, compact stack. The headline, a slim
//! strip showing this computer asleep beside a sandbox of the plan picked, Monthly or Yearly, the
//! plans as spotlight cards, only the licence under them, the trust line; and a bar at the foot
//! from the start, the box's recommended plan picked, with what it costs and the one action:
//! Continue to Payment on sale, Notify Me When Sales Open while paused.
//!
//! Every plan, price, size, word and flag is the box's (`kuvo/account/availability`): the page
//! draws them, and only says the page's own lines. A box from before #5586 sends no words and
//! raises no plan: the cards show their name, price and size alone, the first plan picked.

use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, point,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::plans::{Availability, Billing, PlanOffer};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    theme::{Colors, radius, scaled, space},
};

use super::{Choice, PlansView};
use crate::plans::{Held, capitalised, money, per, size};

const HEADLINE: &str = "Give your agents a computer that’s ready whenever you are.";
const SUBLINE: &str = "It keeps working while your laptop sleeps, and wakes by itself when there’s work.";
const LICENCE_LINE: &str = "Use Kuvo at work on your own computers.";
const KEEP: &str = "Keep your launch price as long as you stay subscribed.";
const TRUST: [&str; 3] = ["Free on your own computers", "Use your own agent plans", "Cancel anytime"];
const SMALL_PRINT: &str = "You pay in your browser through Creem; card details never reach Kuvo. Prices before tax.";

fn semibold(size: f32, line: f32) -> gpui::Div {
    div().font_family(kuvo_ui::theme::UI_FONT).text_size(scaled(px(size))).line_height(scaled(px(line))).font_weight(FontWeight::SEMIBOLD)
}

/// A colour, lighter.
fn tint(color: Hsla, alpha: f32) -> Hsla {
    color.opacity(alpha)
}

/// The card's shadow and a soft glow under it.
fn glow(cx: &App, color: Hsla) -> Vec<BoxShadow> {
    let mut shadows = cx.theme().card_shadow();
    shadows.push(BoxShadow { color, offset: point(px(0.), px(10.)), blur_radius: px(32.), spread_radius: px(-6.), inset: false });
    shadows
}

fn check_line(words: &str, color: Hsla, text: Hsla) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap(space::S2)
        .child(div().pt(px(3.)).child(Icon::new(IconName::Check).size(IconSize::XSmall).color(color)))
        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(text).child(words.to_owned()))
}

fn trust(c: &Colors) -> gpui::Div {
    div().flex().flex_wrap().justify_center().gap_x(space::S4).gap_y(space::S1).children(TRUST.iter().map(|words| {
        div()
            .flex()
            .items_center()
            .gap(space::S1_5)
            .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(*words))
    }))
}

fn plan_size(plan: &PlanOffer) -> Option<String> {
    size(plan.cpus, plan.memory_gb, plan.disk_gb)
}

/// The year's saving, from the prices: "2 months free".
fn saving(availability: &Availability) -> Option<String> {
    availability.plans.iter().filter(|plan| plan.price.monthly_cents > 0).min_by_key(|plan| plan.price.monthly_cents).and_then(|plan| {
        let months = (plan.price.yearly_cents as f64 / plan.price.monthly_cents as f64).round() as i64;
        (months < 12 && months > 0).then(|| format!("{} months free", 12 - months))
    })
}

fn per_short(billing: Billing) -> &'static str {
    match billing {
        Billing::Monthly => "/ month",
        Billing::Yearly => "/ year",
    }
}

/// A plan's power in the smallest plan's steps, and how many steps the biggest has.
fn power(plan: &PlanOffer, availability: &Availability) -> (u32, u32) {
    let smallest = availability.plans.iter().map(|plan| plan.units).filter(|units| *units > 0.).fold(f64::INFINITY, f64::min);
    let smallest = if smallest.is_finite() { smallest } else { 1. };
    let biggest = availability.plans.iter().map(|plan| plan.units).fold(0., f64::max);
    let most = ((biggest / smallest).round() as u32).clamp(1, 8);
    (((plan.units / smallest).round() as u32).clamp(1, most), most)
}

/// The licence's name as the box says it.
fn licence_name(availability: &Availability) -> String {
    if availability.licence.name.is_empty() { "Work licence".to_owned() } else { availability.licence.name.clone() }
}

/// What the bar offers for the pick.
enum Act {
    Pay,
    /// Not on sale yet, or sold out for now: be told, or told already.
    Notify { told: bool },
    /// Nothing (a plan can't be changed while sales are paused).
    None,
}

impl PlansView {
    /// The plan of the sandbox whose plan this changes.
    fn current_plan(&self, cx: &App) -> Option<String> {
        let id = self.changing.as_deref()?;
        self.account.read(cx).subscription(id)?.sandbox.as_ref().map(|sandbox| sandbox.plan.clone())
    }

    /// Whether the account has the most sandboxes it can rent (a new purchase only).
    fn full(&self, availability: &Availability, cx: &App) -> bool {
        self.changing.is_none() && availability.sandbox_limit.is_some_and(|limit| self.account.read(cx).sandboxes().len() as u32 >= limit)
    }

    /// Whether a plan's card can be picked: for a new sandbox, any plan while there's room for one
    /// more (one not on sale yet, or sold out, to be told when it is); for a sandbox's new plan,
    /// another plan on sale now.
    fn plan_pickable(&self, plan: &PlanOffer, availability: &Availability, cx: &App) -> bool {
        match self.current_plan(cx) {
            Some(current) => current != plan.id && availability.open() && plan.available,
            None if self.changing.is_some() => availability.open() && plan.available,
            None => !self.full(availability, cx),
        }
    }

    /// Whether only the licence can be picked: when the box says it's for sale, and it isn't held.
    fn licence_pickable(&self, availability: &Availability, cx: &App) -> bool {
        self.changing.is_none() && availability.licence_available() && self.account.read(cx).licence_now() == Held::None
    }

    /// What's picked, kept true to what the box says: a pick that can't be had any more is let
    /// go, and a new purchase starts with the box's recommended plan picked (else the first).
    fn settle(&mut self, availability: &Availability, cx: &App) {
        let keep = match &self.choice {
            None => true,
            Some(Choice::Plan(id)) => availability.plan(id).is_some_and(|plan| self.plan_pickable(plan, availability, cx)),
            Some(Choice::Licence) => self.licence_pickable(availability, cx),
        };
        if !keep {
            self.choice = None;
        }
        if self.choice.is_none() && self.changing.is_none() {
            let first = availability.recommended().into_iter().chain(&availability.plans).find(|plan| self.plan_pickable(plan, availability, cx));
            self.choice = first.map(|plan| Choice::Plan(plan.id.clone()));
        }
    }

    /// The plan the strip shows: the one pointed at, else picked, else the box's recommendation,
    /// else the first.
    fn previewed<'a>(&self, availability: &'a Availability) -> Option<&'a PlanOffer> {
        let picked = match &self.choice {
            Some(Choice::Plan(id)) => Some(id.as_str()),
            _ => None,
        };
        self.pointed
            .as_deref()
            .and_then(|id| availability.plan(id))
            .or_else(|| picked.and_then(|id| availability.plan(id)))
            .or_else(|| availability.recommended())
            .or_else(|| availability.plans.first())
    }

    /// Monthly or Yearly, as a pill, with the year's saving on Yearly.
    fn billing_pill(&self, saving: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let shadow = cx.theme().card_shadow();
        let segment = |id: &'static str, label: &'static str, billing: Billing, badge: Option<String>, cx: &mut Context<Self>| {
            let picked = self.billing == billing;
            div()
                .id(id)
                .debug_selector(move || format!("{id}{}", if picked { "-picked" } else { "" }))
                .flex()
                .items_center()
                .gap(space::S2)
                .px(space::S4)
                .h(px(30.))
                .rounded(radius::PILL)
                .text_ui(TypeSize::Small)
                .when(picked, |d| d.bg(c.card).text_color(c.text).medium().shadow(shadow.clone()))
                .when(!picked, |d| d.text_color(c.text_muted).cursor_pointer().hover(|d| d.text_color(c.text)))
                .child(label)
                .children(badge.map(|badge| div().px(space::S1_5).h(px(18.)).flex().items_center().rounded(radius::PILL).bg(tint(c.success, 0.14)).text_ui(TypeSize::Caption).medium().text_color(c.success).child(badge)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_billing(billing, cx)))
        };
        div()
            .flex()
            .items_center()
            .p(px(3.))
            .rounded(radius::PILL)
            .bg(c.sunken)
            .border_1()
            .border_color(c.border)
            .child(segment("plans-monthly", "Monthly", Billing::Monthly, None, cx))
            .child(segment("plans-yearly", "Yearly", Billing::Yearly, saving, cx))
            .into_any_element()
    }

    /// What the box refused, in its words.
    fn problem_line(&self, c: &Colors) -> Option<gpui::Div> {
        self.problem.clone().map(|problem| div().debug_selector(|| "plans-problem".into()).text_ui(TypeSize::Small).text_color(c.danger).child(problem))
    }

    /// The page, for a new purchase or a sandbox's new plan.
    pub(super) fn page(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        self.settle(availability, cx);
        if self.changing.is_some() {
            return self.change_page(availability, cx);
        }
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let held = account.licence_now();
        let rented = account.sandboxes().len() as u32;
        let full = self.full(availability, cx);
        let line = full.then(|| div().debug_selector(|| "plans-full".into()).pt(space::S2).text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("You have the most sandboxes an account can rent ({rented}).")));
        let cards = self.cards(availability, None, cx);
        let licence = (held == Held::None).then(|| self.licence_row(availability, cx));
        // (Nothing picked, the bar isn't there: what the box refused is said under the cards.)
        let problem = self.choice.is_none().then(|| self.problem_line(&c)).flatten();
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .child(self.hero(availability, cx))
            .child(div().pt(space::S5).child(self.billing_pill(saving(availability), cx)))
            .children(line)
            .child(div().pt(space::S5).w_full().child(cards))
            .children(problem.map(|line| line.pt(space::S3)))
            .children(licence.map(|row| div().pt(space::S4).w_full().child(row)))
            .into_any_element()
    }

    /// The headline, and the strip: this computer asleep beside a sandbox of the plan picked (or,
    /// only the licence picked, the licence).
    fn hero(&mut self, availability: &Availability, cx: &mut Context<Self>) -> gpui::Div {
        let c = cx.theme().colors.clone();
        let licence = self.pointed.is_none() && self.choice == Some(Choice::Licence);
        let shown = if licence { Some(None) } else { self.previewed(availability).cloned().map(Some) };
        div()
            .w_full()
            .pt(space::S8)
            .flex()
            .flex_col()
            .items_center()
            .when(!availability.open(), |d| d.child(div().debug_selector(|| "plans-opening-soon".into()).pb(space::S2).text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child("OPENING SOON")))
            .child(semibold(34., 42.).debug_selector(|| "plans-headline".into()).text_color(c.text).text_center().child(HEADLINE))
            .child(div().pt(space::S1_5).text_ui(TypeSize::Body).text_color(c.text_muted).text_center().child(SUBLINE))
            .children(shown.map(|plan| div().pt(space::S5).child(self.strip(plan.as_ref(), availability, &c, cx))))
    }

    /// "Stand-in Mac · Sleeping ☾ ····· ☁ Sandbox · Pro · 4 CPUs · 2 agents running"; for only
    /// the licence, "Stand-in Mac ····· 🛡 Work licence · Use Kuvo at work on your own computers."
    fn strip(&self, plan: Option<&PlanOffer>, availability: &Availability, c: &Colors, cx: &App) -> gpui::Div {
        let dots = div().flex().items_center().gap(px(4.)).children((0..5).map(|_| div().size(px(3.)).rounded(radius::PILL).bg(c.border_strong)));
        let pill = || div().flex().items_center().gap(space::S2).px(space::S3).h(px(34.)).rounded(radius::PILL).border_1();
        let here = pill()
            .bg(c.sunken)
            .border_color(c.border)
            .child(Icon::new(self.here_icon).size(IconSize::Nav).color(c.text_faint))
            .child(div().max_w(px(200.)).truncate().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(self.here.clone()))
            .when(plan.is_some(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_faint).child("Sleeping")).child(Icon::new(IconName::Moon).size(IconSize::XSmall).color(c.text_faint)));
        let other = match plan {
            Some(plan) => {
                let (agents, _) = power(plan, availability);
                let mut running = vec![plan.price.name.clone()];
                running.extend(plan.cpus.map(|cpus| format!("{cpus} CPUs")));
                running.push(format!("{agents} {} running", if agents == 1 { "agent" } else { "agents" }));
                let live = div().size(px(14.)).flex().items_center().justify_center().rounded(radius::PILL).bg(tint(c.success, 0.22)).child(div().size(px(8.)).rounded(radius::PILL).bg(c.success));
                pill()
                    .bg(c.card)
                    .border_color(tint(c.success, 0.45))
                    .shadow(glow(cx, tint(c.success, 0.22)))
                    .child(live)
                    .child(Icon::new(IconName::Cloud).size(IconSize::Nav).color(c.text))
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Sandbox"))
                    .child(div().debug_selector(|| "plans-strip-plan".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("· {}", running.join(" · "))))
            }
            None => pill()
                .debug_selector(|| "plans-strip-licence".into())
                .bg(c.card)
                .border_color(tint(c.accent, 0.45))
                .shadow(glow(cx, tint(c.accent, 0.20)))
                .child(Icon::new(IconName::Shield).size(IconSize::Nav).color(c.accent_text))
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(licence_name(availability)))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("· {LICENCE_LINE}"))),
        };
        // (On a narrow window the second pill goes under the first, its dots with it.)
        div()
            .debug_selector(|| "plans-strip".into())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap(space::S3)
            .child(here)
            .child(div().flex().items_center().gap(space::S3).child(dots).child(other))
    }

    /// The plans side by side. `current`: the plan of the sandbox whose plan this changes.
    fn cards(&mut self, availability: &Availability, current: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let plans = availability.plans.clone();
        // (Room for the longest pitch in every card, so their prices line up.)
        let pitched = plans.iter().any(|plan| plan.pitch.is_some());
        let cards: Vec<AnyElement> = plans
            .iter()
            .map(|plan| {
                let pickable = self.plan_pickable(plan, availability, cx);
                let picked = self.choice.as_ref() == Some(&Choice::Plan(plan.id.clone()));
                let mark_current = current == Some(plan.id.as_str());
                self.card(plan, availability, pickable, picked, mark_current, pitched, cx)
            })
            .collect();
        // (Side by side; on a narrow window they wrap.)
        div().w_full().flex().flex_wrap().justify_center().items_stretch().gap(space::S5).children(cards).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn card(&mut self, plan: &PlanOffer, availability: &Availability, pickable: bool, picked: bool, current: bool, pitched: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let cents = plan.price.cents(self.billing);
        let billed = match self.billing {
            Billing::Monthly => "billed monthly",
            Billing::Yearly => "billed yearly",
        };
        // "Launch price · billed monthly", quietly; yearly, what it comes to a month under it.
        let under = div().flex().gap_x(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted).map(|d| {
            if plan.price.launch_price {
                d.child(div().debug_selector(|| "plans-launch-price".into()).child("Launch price")).child("·").child(billed)
            } else {
                d.child(capitalised(billed))
            }
        });
        let monthly = (self.billing == Billing::Yearly).then(|| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("{} a month", money(plan.price.yearly_cents / 12, &plan.price.currency))));
        let (steps, most) = power(plan, availability);
        let meter = div().debug_selector(|| "plans-power".into()).flex().flex_none().gap(px(3.)).children((0..most).map(|ix| div().w(px(10.)).h(px(6.)).rounded(px(2.)).bg(if ix < steps { c.accent } else { tint(c.text, 0.10) })));
        let sold_out = availability.open() && !plan.available;
        let pill = |selector: &'static str, words: &'static str, filled: bool| {
            div()
                .debug_selector(move || selector.into())
                .flex_none()
                .px(space::S2)
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(radius::PILL)
                .text_ui(TypeSize::Caption)
                .font_weight(FontWeight::SEMIBOLD)
                .when(filled, |d| d.bg(c.accent).text_color(c.text_on_accent))
                .when(!filled, |d| d.border_1().border_color(c.border_strong).text_color(c.text_muted))
                .child(words)
        };
        let selector = format!("plans-pick-{}{}", plan.id, if picked { "-picked" } else { "" });
        let pick_id = plan.id.clone();
        let hover_id = plan.id.clone();
        div()
            .id(SharedString::from(format!("plans-pick-{}", plan.id)))
            .debug_selector(move || selector)
            .flex_1()
            .min_w(px(280.))
            .max_w(px(480.))
            .flex()
            .flex_col()
            .gap(space::S4)
            // (The picked card's border is a pixel wider: its padding a pixel less, so nothing moves.)
            .p(if picked { space::S5 - px(1.) } else { space::S5 })
            .rounded(radius::CARD)
            .bg(c.card)
            .border_1()
            .border_color(if picked { c.accent } else { c.border })
            .when(!picked, |d| d.shadow(cx.theme().card_shadow()))
            .when(picked, |d| d.border_2().shadow(glow(cx, tint(c.accent, 0.30))))
            .when(pickable && !picked, |d| d.cursor_pointer().hover(|d| d.border_color(c.border_strong)))
            .when(pickable, |d| d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(Some(Choice::Plan(pick_id.clone())), cx))))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let pointed = hovered.then(|| hover_id.clone());
                // (Leaving one card for the next says both, in either order.)
                if pointed.is_some() || this.pointed.as_deref() == Some(hover_id.as_str()) {
                    this.pointed = pointed;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(semibold(18., 24.).flex_1().text_color(c.text).child(plan.price.name.clone()))
                            .when(sold_out, |d| d.child(pill("plans-sold-out", "Sold out", false)))
                            .when(current, |d| d.child(pill("plans-current", "Current", false)))
                            .when(plan.recommended && !current, |d| d.child(pill("plans-recommended", "Recommended", true))),
                    )
                    .when(pitched, |d| d.child(div().min_h(TypeSize::Small.line_height() * 3.).text_ui(TypeSize::Small).text_color(c.text_muted).children(plan.pitch.clone()))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(div().flex_1().flex().items_baseline().gap(space::S1_5).child(semibold(36., 40.).text_color(c.text).child(money(cents, &plan.price.currency))).child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(per_short(self.billing))))
                            // (Its power beside the other plans', like a signal.)
                            .child(meter),
                    )
                    .child(under)
                    .children(monthly)
                    .children(plan_size(plan).map(|size| div().pt(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child(size))),
            )
            .when(!plan.points.is_empty() || plan.note.is_some(), |d| {
                d.child(div().h(px(1.)).w_full().bg(c.border)).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::S2)
                        .when(!plan.points.is_empty(), |d| d.debug_selector(|| "plans-points".into()))
                        .children(plan.points.iter().map(|point| check_line(point, if picked { c.accent_text } else { c.text_muted }, c.text)))
                        // (A limit, said plainly: no check beside it.)
                        .children(plan.note.clone().map(|note| div().debug_selector(|| "plans-note".into()).pl(px(20.)).text_ui(TypeSize::Small).text_color(c.text_muted).child(note))),
                )
            })
            .into_any_element()
    }

    /// Only the licence, under the plans, while it isn't held: picked like a card.
    fn licence_row(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let pickable = self.licence_pickable(availability, cx);
        let picked = self.choice == Some(Choice::Licence);
        let licence = &availability.licence;
        let selector = if picked { "plans-pick-licence-picked" } else { "plans-pick-licence" };
        div()
            .id("plans-pick-licence")
            .debug_selector(move || selector.into())
            .w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .px(if picked { space::S5 - px(1.) } else { space::S5 })
            .h(px(48.))
            .rounded(radius::POPOVER)
            .bg(c.card)
            .border_1()
            .border_color(if picked { c.accent } else { c.border })
            .when(picked, |d| d.border_2().shadow(glow(cx, tint(c.accent, 0.24))))
            .when(!picked, |d| d.shadow(cx.theme().card_shadow()))
            .when(pickable && !picked, |d| d.cursor_pointer().hover(|d| d.border_color(c.border_strong)))
            .when(pickable, |d| d.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick(Some(Choice::Licence), cx))))
            .child(Icon::new(IconName::Shield).size(IconSize::Nav).color(if picked { c.accent_text } else { c.text_muted }))
            .child(div().flex_none().text_ui(TypeSize::Small).medium().text_color(c.text).child("Only need the work licence?"))
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(LICENCE_LINE))
            .child(div().flex_none().text_ui(TypeSize::Small).medium().text_color(c.text).child(format!("{} {}", money(licence.cents(self.billing), &licence.currency), per(self.billing))))
            // (A radio while it can be picked, as the cards can.)
            .when(pickable || picked, |d| {
                d.child(
                    div()
                        .debug_selector(|| "plans-licence-radio".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(radius::PILL)
                        .border_1()
                        .border_color(if picked { c.accent } else { c.border_strong })
                        .when(picked, |d| d.bg(c.accent).child(div().size(px(6.)).rounded(radius::PILL).bg(c.text_on_accent))),
                )
            })
            .into_any_element()
    }

    /// A sandbox's new plan: its name, the plans with its own marked, and one Change Plan.
    fn change_page(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let open = availability.open();
        let account = self.account.read(cx);
        let sandbox = self.changing.as_deref().and_then(|id| account.subscription(id)).and_then(|subscription| subscription.sandbox.clone());
        let name = sandbox.as_ref().and_then(|sandbox| sandbox.name.clone()).unwrap_or_else(|| "this sandbox".into());
        let current = sandbox.map(|sandbox| sandbox.plan);
        let hint = if open { "Pick its new plan. It keeps its sessions, bots and files." } else { "Plans can’t be changed while they’re not on sale." };
        let cards = self.cards(availability, current.as_deref(), cx);
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(space::S8)
            .child(semibold(30., 38.).debug_selector(|| "plans-headline".into()).text_color(c.text).text_center().child(format!("Change {name}’s plan")))
            .child(div().pt(space::S1_5).debug_selector(|| "plans-summary".into()).text_ui(TypeSize::Body).text_color(c.text_muted).child(hint))
            .child(div().pt(space::S5).child(self.billing_pill(saving(availability), cx)))
            .child(div().pt(space::S5).w_full().child(cards))
            .children(self.problem_line(&c).filter(|_| self.choice.is_none() || !open).map(|line| line.pt(space::S3)))
            .into_any_element()
    }

    /// The reassurance under the bar, the page's last lines: the trust line, and while on sale how
    /// paying works. Only for a new purchase.
    pub(super) fn footer(&self, availability: &Availability, cx: &App) -> Option<AnyElement> {
        if self.changing.is_some() {
            return None;
        }
        let c = &cx.theme().colors;
        Some(
            div()
                .debug_selector(|| "plans-footer".into())
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .px(space::S8)
                .pb(space::S5)
                .child(trust(c))
                .when(availability.open(), |d| d.child(div().pt(space::S1).text_center().text_ui(TypeSize::Caption).text_color(c.text_muted).child(SMALL_PRINT)))
                .into_any_element(),
        )
    }

    /// What the bar offers for the pick.
    fn act(&self, availability: &Availability) -> Act {
        let open = availability.open();
        match &self.choice {
            _ if self.changing.is_some() && !open => Act::None,
            Some(Choice::Plan(id)) => match availability.plan(id) {
                Some(plan) if open && plan.available => Act::Pay,
                Some(_) if self.changing.is_some() => Act::None,
                _ => Act::Notify { told: self.waitlisted.contains(id) },
            },
            Some(Choice::Licence) if open => Act::Pay,
            _ => Act::None,
        }
    }

    /// The bar under the page (at the window's foot once the page scrolls): what's picked, what it
    /// costs, and the one action.
    pub(super) fn bar(&mut self, availability: &Availability, cx: &mut Context<Self>) -> Option<AnyElement> {
        let act = self.act(availability);
        if matches!(act, Act::None) {
            return None;
        }
        let c = cx.theme().colors.clone();
        let open = availability.open();
        let own_licence = matches!(self.account.read(cx).licence_now(), Held::Own(_));
        let changing = self.changing.is_some();
        let (id, title, cents, currency, launch, includes_licence) = match self.choice.as_ref()? {
            Choice::Plan(id) => {
                let plan = availability.plan(id)?;
                (Some(id.clone()), plan.price.name.clone(), plan.price.cents(self.billing), plan.price.currency.clone(), plan.price.launch_price, plan.includes_licence)
            }
            Choice::Licence => (None, licence_name(availability), availability.licence.cents(self.billing), availability.licence.currency.clone(), availability.licence.launch_price, false),
        };
        // What it is, or why it can't be bought yet.
        let line = match (&act, id.is_some()) {
            (Act::Notify { .. }, _) if !open => div().debug_selector(|| "plans-not-on-sale".into()).child(if launch { "Launch price, opening soon" } else { "Opening soon" }),
            (Act::Notify { .. }, _) => div().child("Sold out for now"),
            (_, true) if includes_licence => div().child("One sandbox of your own · work licence included"),
            (_, true) => div().child("One sandbox of your own"),
            _ => div().child(LICENCE_LINE),
        };
        let ends = (includes_licence && own_licence && !changing && matches!(act, Act::Pay)).then_some("Your separate work licence then ends, so you don’t pay for it twice.");
        let keep = (launch && !changing).then(|| div().debug_selector(|| "plans-launch-line".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child(KEEP));
        let busy = self.changing_busy;
        let action: AnyElement = match act {
            Act::Pay => div()
                .debug_selector(|| "plans-continue".into())
                .flex_none()
                .child(Button::new("plans-continue", if changing { "Change Plan" } else { "Continue to Payment" }).accent().size(ButtonSize::Large).disabled(busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.go_on(cx))))
                .into_any_element(),
            Act::Notify { told: true } => div()
                .debug_selector(|| "plans-waitlisted".into())
                .flex_none()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .px(space::S4)
                .h(px(40.))
                .rounded(radius::NAV)
                .bg(tint(c.success, 0.10))
                .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success))
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(match self.account.read(cx).email() {
                    Some(email) => format!("You’re on the list. We’ll email {email}."),
                    None => "You’re on the list".to_owned(),
                }))
                .into_any_element(),
            Act::Notify { told: false } => {
                let plan = id.clone().unwrap_or_default();
                let (button, label) = if open { (format!("plans-waitlist-{plan}"), "Tell Me When It’s Back") } else { ("plans-waitlist".to_owned(), "Notify Me When Sales Open") };
                let selector = button.clone();
                div()
                    .debug_selector(move || selector)
                    .flex_none()
                    .child(Button::new(SharedString::from(button), label).accent().size(ButtonSize::Large).on_click(cx.listener(move |this, _, _, cx| this.waitlist(plan.clone(), cx))))
                    .into_any_element()
            }
            Act::None => return None,
        };
        Some(
            div()
                .w_full()
                .flex_none()
                .flex()
                .justify_center()
                .px(space::S8)
                .pb(space::S4)
                .child(
                    div()
                        .id("plans-bar")
                        .debug_selector(|| "plans-bar".into())
                        .occlude()
                        .w_full()
                        .max_w(px(1000.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(space::S5)
                        .gap_y(space::S2)
                        .pl(space::S6)
                        .pr(space::S3)
                        .py(space::S3)
                        .rounded(radius::CARD)
                        .bg(c.elevated)
                        .border_1()
                        .border_color(c.border)
                        .shadow(cx.theme().elevated_shadow())
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(280.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(space::S2)
                                        .child(div().flex_none().text_ui(TypeSize::Body).font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(title))
                                        .child(div().debug_selector(|| "plans-summary".into()).min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)),
                                )
                                .children(keep)
                                .children(ends.map(|ends| div().debug_selector(|| "plans-licence-ends".into()).text_ui(TypeSize::Caption).text_color(c.text_muted).child(ends)))
                                .children(self.problem_line(&c)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .ml_auto()
                                .flex()
                                .items_center()
                                .gap(space::S5)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_end()
                                        .child(div().flex().items_baseline().gap(space::S1).child(semibold(22., 28.).text_color(c.text).child(money(cents, &currency))).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(per(self.billing))))
                                        .children(open.then(|| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Cancel anytime"))),
                                )
                                .child(action),
                        ),
                )
                .into_any_element(),
        )
    }
}
