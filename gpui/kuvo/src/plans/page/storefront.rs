//! Plans as the user picked it (round 2): what a computer from Kuvo is beside a picture of it at
//! work, then the sizes, each a card with its launch price said in a band across its top, its specs
//! as rows, and its count and total above its buy button; last the work licence alone as one quiet
//! row while it isn't held. Opened for one sandbox, the same cards change its plan: its own marked,
//! each other one on sale switched to with its button.
//!
//! Every plan, price, size, count's label and word on a card is the box's
//! (`kuvo/account/availability`, its `shown` words), as is how many more can be rented; the page
//! says only its own lines. What the box doesn't say isn't drawn.

use gpui::{AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_box::plans::{Availability, Billing, PlanOffer};
use kuvo_ui::{
    ActiveTheme as _, ButtonStyle, Card, Chip, ChipTone, Display, DotSize, Icon, IconName, IconSize, ListRow, Notice, Segment, Segmented, StatusDot, Stepper, StyledType as _, Tone, TypeSize,
    button::{Button, ButtonSize},
    small::point,
    theme::space,
};

use super::{Choice, PlansView};
use crate::plans::Held;

#[cfg(feature = "stand-in")]
mod workshop;
#[cfg(feature = "stand-in")]
pub use workshop::Direction;

/// The narrowest a size card is drawn.
const CARD_MIN: gpui::Pixels = px(260.);
const HEADLINE: [&str; 2] = ["A second computer for", "always-on bots and heavy work."];
const PITCH: [(&str, &str); 2] = [
    ("Overnight runs", "Bots keep their schedules while your laptop sleeps, waking for each run."),
    ("Heavy work", "Big builds, big repos and many agents at once, while your laptop stays cool."),
];

/// What a size's buy button does now.
enum Buy {
    Pay,
    /// Changing a sandbox's plan: to this one.
    Switch,
    /// Changing a sandbox's plan: this is it already.
    Current,
    /// Changing a sandbox's plan: not to this one now (not on sale).
    Nothing,
    /// Not on sale yet, or sold out for now: be told when it is (told already: said so).
    Notify { told: bool },
    /// The account has the most it can rent: why.
    Full,
}

impl PlansView {
    /// The plan of the sandbox whose plan this changes.
    fn current_plan(&self, cx: &App) -> Option<String> {
        let id = self.changing.as_deref()?;
        self.account.read(cx).subscription(id)?.sandbox.as_ref().map(|sandbox| sandbox.plan.clone())
    }

    /// Monthly or Yearly, as the page's one big switch, with the year's saving (the box's) on Yearly.
    fn billing_pill(&self, saving: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let segment = |id: &'static str, label: &'static str, billing: Billing, badge: Option<String>, cx: &mut Context<Self>| {
            let picked = self.billing == billing;
            let segment = Segment::new(label)
                .id(if picked { format!("{id}-picked") } else { id.to_owned() })
                .selected(picked)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_billing(billing, cx)));
            match badge {
                Some(badge) => segment.trailing(Chip::new(SharedString::from(format!("{id}-saving")), badge).small().pill().strong().tone(ChipTone::Success)),
                None => segment,
            }
        };
        Segmented::new("plans-billing")
            .pill()
            .segment(segment("plans-monthly", "Monthly", Billing::Monthly, None, cx))
            .segment(segment("plans-yearly", "Yearly", Billing::Yearly, saving, cx))
            .into_any_element()
    }

    /// What the box refused, in its words.
    fn problem_line(&self) -> Option<gpui::Div> {
        self.problem.clone().map(|problem| div().w_full().child(Notice::said("plans-problem", Tone::Error, problem)))
    }

    /// A sandbox's new plan: its name, the sizes with its own marked, and a button on each other
    /// one on sale.
    pub(super) fn change_page(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let open = availability.open();
        let account = self.account.read(cx);
        let sandbox = self.changing.as_deref().and_then(|id| account.subscription(id)).and_then(|subscription| subscription.sandbox.clone());
        let name = sandbox.as_ref().and_then(|sandbox| sandbox.name.clone()).unwrap_or_else(|| "this sandbox".into());
        let hint = if open { "Pick its new plan. It keeps its sessions, bots and files." } else { "Plans can’t be changed while they’re not on sale." };
        let current = self.current_plan(cx);
        let plans = availability.plans.clone();
        let cards: Vec<AnyElement> = plans.iter().map(|plan| self.size_card(plan, availability, None, false, current.as_deref(), cx)).collect();
        let narrow = self.narrow();
        div()
            .relative()
            .w_full()
            .pt(space::S10)
            .flex()
            .flex_col()
            .child(self.measure())
            .child(
                div()
                    .pb(space::S4)
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap(space::S4)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.))
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(div().debug_selector(|| "plans-headline".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(format!("Change {name}’s plan")))
                            .child(div().debug_selector(|| "plans-summary".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(hint)),
                    )
                    .child(self.billing_pill(availability.saving.clone(), cx)),
            )
            .child(Self::sizes(cards, narrow))
            .children(self.problem_line().map(|line| line.pt(space::S3)))
            .into_any_element()
    }

    /// Narrower than three sizes across (as last drawn): they stack, one to a row.
    fn narrow(&self) -> bool {
        let width = self.width.get();
        width > px(0.) && width < CARD_MIN * 3. + space::S4 * 2.
    }

    /// Measures the store as it's drawn, and draws it again where its width changed.
    fn measure(&self) -> impl IntoElement {
        let width = self.width.clone();
        gpui::canvas(
            move |bounds, window, cx| {
                // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                if width.replace(bounds.size.width) != bounds.size.width {
                    window.defer(cx, |window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// The size cards: side by side, or one to a row where it's narrow.
    fn sizes(cards: Vec<AnyElement>, narrow: bool) -> AnyElement {
        let row = div().debug_selector(|| "plans-sizes".into()).w_full().flex().gap(space::S4);
        if narrow {
            row.flex_col().children(cards.into_iter().map(|card| div().w_full().flex().child(card))).into_any_element()
        } else {
            row.flex_wrap().items_stretch().children(cards).into_any_element()
        }
    }

    /// A sandbox's plan changed to `plan`.
    fn switch(&mut self, plan: String, cx: &mut Context<Self>) {
        self.choice = Some(Choice::Plan(plan));
        self.go_on(cx);
    }


    /// How many of a size are to be bought, as its stepper says.
    pub fn count_of(&self, plan: &str) -> u32 {
        self.counts.get(plan).copied().unwrap_or(1)
    }

    /// A size's stepper set to `count` (shots).
    pub fn set_count(&mut self, plan: &str, count: u32, cx: &mut Context<Self>) {
        self.counts.insert(plan.to_owned(), count);
        cx.notify();
    }

    /// A size's buy button pressed: that size, that many, then paying (signing in first).
    fn buy(&mut self, plan: String, count: u32, cx: &mut Context<Self>) {
        self.count = count;
        self.resubscribing = None;
        self.choice = Some(Choice::Plan(plan));
        self.go_on(cx);
    }

    /// The work licence's button pressed.
    fn buy_licence(&mut self, cx: &mut Context<Self>) {
        self.count = 1;
        self.resubscribing = None;
        self.choice = Some(Choice::Licence);
        self.go_on(cx);
    }

    pub(super) fn storefront(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(feature = "stand-in")]
        if let Some(direction) = self.direction {
            return self.workshop(direction, availability, cx);
        }
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let held = account.licence_now();
        let rented = account.sandboxes().len();
        // (Not known yet: one at a time, and the box refuses what's past the limit.)
        let room = availability.room;
        let launch = availability.plans.iter().any(|plan| plan.price.launch_price);
        let promise = if launch { "Launch prices stay yours while you’re subscribed. Prices before tax." } else { "Prices before tax." };
        let head = div()
            .pt(space::S10)
            .pb(space::S4)
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap(space::S4)
            .child(
                div()
                    .flex_1()
                    .min_w(px(240.))
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Pick a size"))
                    .child(div().when(launch, |d| d.debug_selector(|| "plans-launch-line".into())).text_ui(TypeSize::Small).text_color(c.text_muted).child(promise)),
            )
            .child(self.billing_pill(availability.saving.clone(), cx));
        let full = (room == Some(0)).then(|| div().debug_selector(|| "plans-full".into()).pb(space::S3).text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("You have the most sandboxes an account can rent ({rented}).")));
        let not_on_sale = (!availability.open()).then(|| div().debug_selector(|| "plans-not-on-sale".into()).pb(space::S3).text_ui(TypeSize::Small).text_color(c.text_muted).child("Opening soon: they can’t be bought yet. Ask to be told when they can."));
        let plans = availability.plans.clone();
        let cards: Vec<AnyElement> = plans.iter().map(|plan| self.size_card(plan, availability, room, launch, None, cx)).collect();
        let licence = (held == Held::None).then(|| self.licence_line(availability, "Use Kuvo for work on computers you already have. Every sandbox plan includes it.", cx));
        let narrow = self.narrow();
        div()
            .relative()
            .w_full()
            .pt(space::S8)
            .flex()
            .flex_col()
            .child(self.measure())
            .child(self.hero(narrow, cx))
            .child(head)
            .children(full)
            .children(not_on_sale)
            .child(Self::sizes(cards, narrow))
            .children(self.problem_line().map(|line| line.pt(space::S3)))
            .children(licence.map(|row| div().pt(space::S5).child(row)))
            .into_any_element()
    }

    /// The headline and what a computer from Kuvo is for, beside a picture of one at work.
    fn hero(&self, narrow: bool, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let subline = format!("A Linux computer Kuvo runs for you. Your bots keep their schedules while {} sleeps, and big builds don’t slow it down.", if self.here_mac { "your Mac" } else { "this computer" });
        let pitch = div().flex().gap(space::S6).children(PITCH.map(|(title, line)| {
            div()
                .flex_1()
                .min_w_0()
                .pt(space::S3)
                .relative()
                .child(kuvo_ui::Divider::row_edge(px(0.)).strong().top_0())
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
        }));
        let words = div()
            .flex_1()
            .min_w(px(360.))
            .flex()
            .flex_col()
            .justify_between()
            .gap(space::S6)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .child(div().debug_selector(|| "plans-headline".into()).flex().flex_col().text_display(Display::Headline).text_color(c.text).children(HEADLINE.map(|line| div().child(line))))
                    .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(subline)),
            )
            .child(pitch);
        div().flex().flex_wrap().gap(space::S8).child(words).child(div().map(|d| if narrow { d.w_full() } else { d.w(px(380.)) }).flex_none().flex().flex_col().child(self.scene(false, cx))).into_any_element()
    }

    /// The promise as a picture: this computer asleep, and a computer from Kuvo at work meanwhile.
    /// (What's at work there is an illustration, the same for everyone.)
    fn scene(&self, compact: bool, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let asleep = div()
            .px(space::S4)
            .py(if compact { space::S2 } else { space::S3 })
            .bg(c.sunken)
            .flex()
            .items_center()
            .gap(space::S3)
            .child(Icon::new(self.here_icon).size(IconSize::Nav).color(c.text_faint))
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(self.here.clone()))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_faint).child(if self.here_mac { "Lid closed" } else { "Asleep" }))
            .child(Icon::new(IconName::Moon).size(IconSize::XSmall).color(c.text_faint));
        let line = |icon: IconName, words: &'static str, when: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(div().flex_none().size(px(20.)).flex().items_center().justify_center().child(Icon::new(icon).size(IconSize::Nav).color(c.icon)))
                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(words))
                .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(when))
        };
        let working = div()
            .px(space::S4)
            .py(if compact { space::S2 } else { space::S4 })
            .flex()
            .flex_col()
            .gap(if compact { space::S2 } else { space::S3 })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(Icon::new(IconName::Cloud).size(IconSize::Medium).color(c.success))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Sandbox")).when(!compact, |d| d.child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("A computer from Kuvo"))))
                    .child(div().flex().items_center().gap(space::S1_5).child(StatusDot::new(c.success).size(DotSize::Medium).halo()).child(div().text_ui(TypeSize::Small).text_color(c.text).child("At work"))),
            )
            .child(line(IconName::Bot, "Inbox Helper drafted 4 replies", "06:40"))
            .when(!compact, |d| d
                .child(line(IconName::Bot, "Release Captain shipped a release", "07:02"))
                .child(line(IconName::Terminal, "Building a big repo with 8 agents", "3 min")));
        Card::new().flush_with_inset(space::S4).fills().selector("plans-scene").child(asleep).child(working).into_any_element()
    }

    /// What a size's button does now.
    fn buy_now(&self, plan: &PlanOffer, availability: &Availability, room: Option<u32>, current: Option<&str>) -> Buy {
        match () {
            _ if current == Some(plan.id.as_str()) => Buy::Current,
            _ if self.changing.is_some() && availability.open() && plan.available => Buy::Switch,
            _ if self.changing.is_some() => Buy::Nothing,
            _ if !availability.open() || !plan.available => Buy::Notify { told: self.waitlisted.contains(&plan.id) },
            _ if room == Some(0) => Buy::Full,
            _ => Buy::Pay,
        }
    }

    /// One size: its name, what it's for, its price, its specs, how many and its buy button, and
    /// what it gives.
    fn size_card(&mut self, plan: &PlanOffer, availability: &Availability, room: Option<u32>, launch: bool, current: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = plan.id.clone();
        let sold_out = availability.open() && !plan.available;
        let name = div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(plan.price.name.clone()))
            .when(sold_out, |d| d.child(Chip::new("plans-sold-out", "Sold out").small().pill().strong().quiet()));
        // (At least two lines, so the parts under it stay level across; a longer pitch is never cut.)
        let fits = div().min_h(TypeSize::Small.line_height() * 2.).text_ui(TypeSize::Small).text_color(c.text_muted).children(plan.pitch.clone());
        let billed = plan.shown.as_ref().map(|shown| shown.billed(self.billing).clone());
        let price = billed.as_ref().map(|billed| {
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(div().flex().items_baseline().gap(space::S1_5).child(div().text_display(Display::Price).text_color(c.text).child(billed.price.clone())).child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(billed.per.clone())))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(billed.under.clone()))
        });
        let about = div().flex().flex_col().gap(space::S4).child(div().flex().flex_col().gap(space::S1).child(name).child(fits)).children(price);
        // What it is muted at the start, how much at the end: only what the box gives.
        let specs: Vec<(String, String)> = plan.shown.iter().flat_map(|shown| shown.specs.iter().map(|spec| (spec.label.clone(), spec.value.clone()))).collect();
        let last = specs.len().saturating_sub(1);
        let specs = (!specs.is_empty()).then(|| {
            let selector = format!("plans-specs-{id}");
            div().debug_selector(move || selector).flex().flex_col().children(specs.into_iter().enumerate().map(|(ix, (label, value))| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::S3)
                    .when(ix > 0, |d| d.pt(space::S2).relative().child(kuvo_ui::Divider::row_edge(px(0.)).top_0()))
                    .when(ix < last, |d| d.pb(space::S2))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(label))
                    .child(div().whitespace_nowrap().text_ui(TypeSize::Small).semibold().tabular().text_color(c.text).child(value))
            }))
        });
        let style = if plan.recommended { ButtonStyle::Accent } else { ButtonStyle::Secondary };
        let buy = self.buy_row(plan, availability, room, current, style, cx);
        let points = (!plan.points.is_empty() || plan.note.is_some()).then(|| {
            div()
                .debug_selector(|| "plans-points".into())
                .flex()
                .flex_col()
                .gap(space::S2)
                .children(plan.points.iter().map(|words| point(words.clone(), plan.recommended, &*cx)))
                // (A limit, said plainly: no check beside it.)
                .children(plan.note.clone().map(|note| div().debug_selector(|| "plans-note".into()).pl(px(20.)).text_ui(TypeSize::Small).text_color(c.text_muted).child(note)))
        });
        let card = Card::new().fills().featured(plan.recommended).selector(format!("plans-tier-{id}"));
        let card = match (launch && plan.price.launch_price, plan.recommended) {
            (true, recommended) => card.band("Launch price", recommended.then(|| "Recommended".into())),
            (false, true) => card.band("Recommended", None),
            (false, false) => card,
        };
        let card = card.child(about).child(div().flex().flex_col().gap(space::S5).children(specs).child(buy)).children(points);
        let mark = plan.recommended.then(|| div().debug_selector(|| "plans-recommended".into()));
        let launch_mark = (launch && plan.price.launch_price).then(|| div().debug_selector(|| "plans-launch-price".into()));
        div().flex_1().min_w(CARD_MIN).flex().flex_col().children(mark).children(launch_mark).child(card).into_any_element()
    }

    /// The count and its total above the purchase action, or the action for a plan off sale.
    fn buy_row(&mut self, plan: &PlanOffer, availability: &Availability, room: Option<u32>, current: Option<&str>, style: ButtonStyle, cx: &mut Context<Self>) -> AnyElement {
        let id = plan.id.clone();
        let most = room.unwrap_or(1).max(1);
        let count = self.count_of(&id).min(most);
        let busy = self.changing_busy;
        let action = self.buy_now(plan, availability, room, current);
        let billed = plan.shown.as_ref().map(|shown| shown.billed(self.billing));
        let button: AnyElement = match action {
            Buy::Current => Button::new(SharedString::from(format!("plans-current-{id}")), "Your Plan").style(ButtonStyle::Secondary).size(ButtonSize::Large).full_width().disabled(true).into_any_element(),
            Buy::Nothing => div().into_any_element(),
            Buy::Switch => {
                let plan_id = id.clone();
                Button::new(SharedString::from(format!("plans-switch-{id}")), format!("Switch to {}", plan.price.name)).style(style).size(ButtonSize::Large).full_width().disabled(busy).loading(busy).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.switch(plan_id.clone(), cx))).into_any_element()
            }
            Buy::Notify { told: true } => Notice::inline(SharedString::from(format!("plans-waitlisted-{id}")), Tone::Success, "You’re on the list").into_any_element(),
            Buy::Notify { told: false } => {
                let label = if availability.open() { "Tell Me When It’s Back" } else { "Notify Me" };
                let plan = id.clone();
                Button::new(SharedString::from(format!("plans-waitlist-{id}")), label).style(style).size(ButtonSize::Large).full_width().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.waitlist(plan.clone(), cx))).into_any_element()
            }
            Buy::Full => Button::new(SharedString::from(format!("plans-buy-{id}")), format!("Get {}", plan.price.name)).style(style).size(ButtonSize::Large).full_width().disabled(true).tooltip("You have the most sandboxes an account can rent").into_any_element(),
            Buy::Pay => {
                let label = billed.and_then(|price| price.buy_label()).map_or_else(|| format!("Get {}", plan.price.name), str::to_owned);
                let plan = id.clone();
                Button::new(SharedString::from(format!("plans-buy-{id}")), label).style(style).size(ButtonSize::Large).full_width().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.buy(plan.clone(), count, cx))).into_any_element()
            }
        };
        if !matches!(action, Buy::Pay) {
            return button;
        }
        let this = cx.entity().downgrade();
        let counted = id.clone();
        let stepper = room.map(|_| {
            Stepper::new(SharedString::from(format!("plans-count-{id}")), count, 1, most)
                .large()
                .counted(format!("{} sandboxes", plan.price.name))
                .at_most(format!("You can add {most} more"))
                .on_change(move |to, _, cx| {
                    this.update(cx, |this, cx| {
                        this.counts.insert(counted.clone(), to);
                        cx.notify();
                    })
                    .ok();
                })
        });
        let total = billed.and_then(|price| price.short_total(count)).map(|amount| {
            let c = &cx.theme().colors;
            let selector = format!("plans-total-{id}-{}-{count}", self.billing.id());
            div()
                .debug_selector(move || selector)
                .flex()
                .flex_col()
                .items_end()
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Total"))
                .child(div().text_ui(TypeSize::Body).semibold().tabular().text_color(c.text).child(amount.to_owned()))
        });
        let summary = (stepper.is_some() || total.is_some()).then(|| {
            div().flex().items_center().justify_between().gap(space::S2).children(stepper).children(total)
        });
        div().flex().flex_col().gap(space::S2).children(summary).child(button).into_any_element()
    }

    /// The work licence alone: a quiet row, never a fourth card.
    fn licence_line(&mut self, availability: &Availability, description: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let can = availability.licence_available();
        let price = availability.licence_shown.as_ref().map(|shown| shown.short(self.billing).to_owned());
        ListRow::new("plans-licence", "Just the work licence")
            .selector("plans-licence")
            .description(description)
            .end_slot(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S4)
                    .children(price.map(|price| div().text_ui(TypeSize::Small).medium().text_color(c.text).child(price)))
                    .when(can, |d| d.child(Button::new("plans-licence-get", "Get Work Licence").outlined().size(ButtonSize::Row).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buy_licence(cx))))),
            )
            .in_card(true, true)
            .into_any_element()
    }
}
