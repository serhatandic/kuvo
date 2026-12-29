//! One column per sandbox size. Each has its own count and total above its
//! purchase button. Changing a sandbox uses the same columns with switch actions.
//! The account supplies the pitches, rates, specs, totals and remaining capacity.

use gpui::{AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_box::plans::{Availability, Billing, PlanOffer};
use kuvo_ui::{
    ActiveTheme as _, ButtonStyle, Chip, ChipTone, Display, Divider, ListRow, Notice, Segment, Segmented, Stepper, StyledType as _, Tone, TypeSize,
    button::{Button, ButtonSize},
    theme::space,
};

use super::{Choice, PlansView};
use crate::areas::Reading;
use crate::plans::Held;

const HEADLINE: [&str; 2] = ["A second computer for", "always-on bots and heavy work."];
/// While only the work licence is on sale.
const LICENCE_HEADLINE: [&str; 2] = ["Use Kuvo for work, on the", "computers you already have."];

fn stack() -> gpui::Div {
    div().flex().flex_col().min_w_0()
}

/// The line under every size's price for `billing`, where it's the same for all of them.
fn one_under(offers: &Availability, billing: Billing) -> Option<&String> {
    let words = &offers.plans.first()?.shown.as_ref()?.billed(billing).under;
    offers.plans.iter().all(|p| p.shown.as_ref().is_some_and(|s| s.billed(billing).under == *words)).then_some(words)
}

/// What a size's buy button does now.
enum Buy {
    Pay,
    /// Changing a sandbox's plan: to this one.
    Switch,
    /// Changing a sandbox's plan: its own size, billed the other way.
    Rebill,
    /// Changing a sandbox's plan: the one it has, in place of the one it was to change to.
    Keep,
    /// Changing a sandbox's plan: this is it already, or (`starts`) will be at its renewal.
    Current {
        starts: bool,
    },
    /// Changing a sandbox's plan: not to this one now (not on sale).
    Nothing,
    /// Not on sale yet, or sold out for now: be told when it is (told already: said so).
    Notify {
        told: bool,
    },
    /// The account has the most it can rent: why.
    Full,
}

/// Whether a sandbox's plan can change to a size now, or why not.
#[derive(Clone, Copy, PartialEq)]
enum Change {
    Room,
    Full,
    Paused,
}

impl PlansView {
    /// The plan of the sandbox whose plan this changes.
    fn current_plan(&self, cx: &App) -> Option<String> {
        let subscription = self.account.read(cx).subscription(self.changing.as_deref()?)?;
        subscription.renewing().next().or(subscription.sandbox.as_ref()).map(|sandbox| sandbox.plan.clone())
    }

    /// Where `plan`, billed as the page's switch says, stands beside the size and billing of the
    /// sandbox whose plan this changes: now, and from its renewal on.
    fn stands(&self, plan: &str, cx: &App) -> Option<Buy> {
        let subscription = self.account.read(cx).subscription(self.changing.as_deref()?)?;
        let sandbox = subscription.renewing().next().or(subscription.sandbox.as_ref())?;
        let picked = (plan, self.billing);
        let now = (sandbox.plan.as_str(), sandbox.billing);
        let next = (sandbox.pending_plan.as_deref().unwrap_or(now.0), sandbox.pending_billing.unwrap_or(now.1));
        match () {
            _ if picked == next => Some(Buy::Current { starts: next != now }),
            _ if picked == now => Some(Buy::Keep),
            _ if plan == now.0 => Some(Buy::Rebill),
            _ => None,
        }
    }

    /// When a change to `billing` starts and is charged, where that's not how the sandbox is billed now.
    fn rebilled(&self, billing: Billing, cx: &App) -> Option<String> {
        let subscription = self.account.read(cx).subscription(self.changing.as_deref()?)?;
        let sandbox = subscription.renewing().next().or(subscription.sandbox.as_ref())?;
        if sandbox.billing == billing {
            return None;
        }
        let renew = if subscription.renewing().count() > 1 { "they renew" } else { "it renews" };
        let day = subscription.period_end.as_deref().and_then(super::super::long_day).map(|day| format!(" on {day}")).unwrap_or_default();
        Some(format!("With {} billing, the change starts when {renew}{day}. You’re charged then, not now.", billing.id()))
    }

    /// The sandboxes a change of plan is for, by name: all those billed together that go on.
    pub(super) fn changed_with(&self, cx: &App) -> Vec<String> {
        let subscription = self.changing.as_deref().and_then(|id| self.account.read(cx).subscription(id));
        subscription.into_iter().flat_map(|subscription| subscription.renewing()).map(|sandbox| sandbox.name.clone().unwrap_or_else(|| "Sandbox".into())).collect()
    }

    /// Changing a plan while it isn't known which sandboxes that's for: nothing is offered, as what it
    /// costs isn't known either.
    pub(super) fn unknown_plan(&self, cx: &mut Context<Self>) -> AnyElement {
        let account = self.account.read(cx);
        if account.asking {
            return stack().size_full().child(kuvo_ui::LoadingLabel::new("plans-change-loading", "Loading this sandbox’s plan…").fill()).into_any_element();
        }
        let why = match (&account.billing, &account.problem) {
            (Reading::Failed(why), _) | (_, Some(why)) => why.clone(),
            _ if account.me.as_ref().is_some_and(|me| me.account.is_none()) => "Sign in to your Kuvo Account to change it.".into(),
            _ => "Your account didn’t list it.".into(),
        };
        kuvo_ui::CouldntLoad::new("plans-change-unread", "Couldn’t Read This Sandbox’s Plan")
            .then(why)
            .quiet()
            .on_retry(cx.listener(|this, _, _, cx| this.account.update(cx, |account, cx| account.refresh(cx))))
            .into_any_element()
    }

    /// Whether the sandbox whose plan this changes can have `plan` now, as the service says, else as
    /// what's on sale does. (A smaller plan gives room back, so it can be picked whatever is on sale.)
    fn changes_to(&self, plan: &PlanOffer, offers: &Availability, current: Option<&str>, cx: &App) -> Change {
        let said = self.changing.as_deref().and_then(|id| self.account.read(cx).subscription(id)).and_then(|subscription| subscription.changes.as_ref()).and_then(|changes| changes.get(&plan.id));
        match said.map(String::as_str) {
            Some("room") => Change::Room,
            Some("sales_paused") => Change::Paused,
            Some(_) => Change::Full,
            None if offers.open() && plan.available || smaller(plan, offers, current) => Change::Room,
            None if !offers.open() || plan.paused => Change::Paused,
            None => Change::Full,
        }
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

    /// What the box refused, in its words; or that a checkout cancelled here is still open in the browser.
    fn problem_line(&self) -> Option<gpui::Div> {
        let said = match &self.problem {
            Some(problem) => Notice::said("plans-problem", Tone::Error, problem.clone()),
            None if self.left_open => Notice::inline("plans-left-open", Tone::Info, "Checkout cancelled").detail("Close its page in your browser too: it can still be paid.").callout(),
            None => return None,
        };
        Some(div().w_full().child(said))
    }

    /// A sandbox's new plan: its name, the sizes with its own marked, and a button on each other
    /// one on sale.
    pub(super) fn change_page(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let names = self.changed_with(cx);
        let title = match names.as_slice() {
            [] => "Change this sandbox’s plan".to_owned(),
            [name] => format!("Change {name}’s plan"),
            several => format!("Change the plan of {} sandboxes", several.len()),
        };
        // (Billed together: said before one is picked, by name, as what's changed is all of them.)
        let together = names.split_last().filter(|(_, rest)| !rest.is_empty()).map(|(last, rest)| format!("{} and {last} are billed together, so their plan changes together.", rest.join(", ")));
        let current = self.current_plan(cx);
        let off = not_now(availability, current.as_deref(), |plan| self.changes_to(plan, availability, current.as_deref(), cx));
        // Monthly's and Yearly's lines laid in one cell, only the picked one's drawn, so the sizes stay
        // where they are whichever is picked.
        let picked = self.billing;
        let hints = [Billing::Monthly, Billing::Yearly].map(|billing| {
            let words = match (&off, self.rebilled(billing, cx)) {
                (Some(off), Some(starts)) => format!("{off} {starts}"),
                (Some(words), None) => words.clone(),
                (None, Some(starts)) => starts,
                (None, None) if names.len() > 1 => "Pick their new plan. They keep their sessions, bots and files.".into(),
                (None, None) => "Pick its new plan. It keeps its sessions, bots and files.".into(),
            };
            let line = div().col_start(1).row_start(1).child(words.clone());
            if billing == picked { line.debug_selector(move || format!("plans-summary-{words}")) } else { line.invisible() }
        });
        let includes = current.as_deref().is_some_and(|id| account.includes_licence(id));
        let licence = if includes {
            let without = licensed(availability).1;
            // (A smaller plan starts at the renewal, however it's billed.)
            let ends = self.changing.as_deref().and_then(|id| account.subscription(id)).and_then(|subscription| super::super::long_day(subscription.period_end.as_deref()?));
            let ends = ends.map_or_else(|| "at renewal".to_owned(), |day| format!("on {day}"));
            (!without.is_empty()).then(|| format!("If you switch to {}, your plan’s work licence ends {ends}.", without.join(" or ")))
        } else {
            account.own_licence().and_then(|own| including(availability).map(|which| format!("{which} the work licence. Pick one and {}", stops_renewing(own))))
        };
        let columns = self.columns(availability, current.as_deref(), false, cx);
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
                            .child(div().debug_selector(|| "plans-headline".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                            .children(together.map(|words| div().debug_selector({ let words = words.clone(); move || format!("plans-together-{words}") }).text_ui(TypeSize::Small).text_color(c.text).child(words)))
                            .child(div().grid().grid_cols(1).text_ui(TypeSize::Small).text_color(c.text_muted).children(hints))
                            .children(licence.map(|words| div().debug_selector({ let words = words.clone(); move || format!("plans-change-licence-{words}") }).text_ui(TypeSize::Small).text_color(c.text_muted).child(words))),
                    )
                    .child(self.billing_pill(availability.saving.clone(), cx)),
            )
            .child(columns)
            .children(self.problem_line().map(|line| line.pt(space::S3)))
            .into_any_element()
    }

    fn narrow(&self) -> bool {
        let width = self.width.get();
        width > px(0.) && width < kuvo_ui::theme::scaled(px(812.))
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

    pub(super) fn storefront(&mut self, offers: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let licence = account.me.is_some() && (!account.signed_in() || account.licence.is_some()) && account.licence_now() == Held::None;
        let rented = account.sandboxes().len();
        // (Said before anything is bought: nobody pays for two without knowing.)
        let own = account.own_licence().filter(|_| offers.open()).and_then(|own| including(offers).map(|which| format!("{which} the work licence. Buy one and {}", stops_renewing(own))));
        let narrow = self.narrow();
        // Sandboxes aren't on sale and the licence is: it comes first, and they follow with their waitlist.
        let paused = !offers.open();
        let first = paused && licence && offers.licence_available();
        let words = if first { LICENCE_HEADLINE } else { HEADLINE };
        let headline = stack().debug_selector(|| "plans-headline".into()).text_display(Display::Headline).text_color(c.text).children(words.map(|line| div().child(line)));
        let header = div().flex().gap(space::S4).flex_wrap().justify_between().items_end().child(headline).child(self.billing_pill(offers.saving.clone(), cx));
        // Use the gap below the headline for the sales note. Measure both messages in
        // the same cell even when neither is shown, so wrapping can't move the sizes.
        let full = !paused && offers.room == Some(0);
        let note = |show: bool, id: &'static str| {
            let line = div().col_start(1).row_start(1);
            if show { line.debug_selector(move || id.into()) } else { line.invisible() }
        };
        let status = div()
            .grid()
            .grid_cols(1)
            .items_center()
            .min_h(space::S10)
            .py(space::S2)
            .text_ui(TypeSize::Body)
            .text_color(c.text_muted)
            .child(note(paused, "plans-not-on-sale").child("Sandboxes aren’t on sale right now. Choose a size to get an email when they are."))
            .child(note(full, "plans-full").child(format!("You have the most sandboxes an account can rent ({rented}).")));
        // Show common terms once. Annual equivalents still sit with their own rate.
        let shared = one_under(offers, self.billing).filter(|words| !words.is_empty());
        let terms = "Prices before tax.";
        // Keep the licence in place when the shared terms wrap onto a second line.
        let terms = div()
            .grid()
            .grid_cols(1)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(div().col_start(1).row_start(1).when(!paused && shared.is_some(), |d| d.invisible()).child(terms))
            .children(shared.map(|words| div().col_start(1).row_start(1).when(paused, |d| d.invisible()).child(format!("{words}. {terms}"))));
        stack()
            .w_full()
            .relative()
            .pt(if narrow { space::S6 } else { space::S10 })
            .child(self.measure())
            .child(header)
            .when(first, |d| {
                d.child(div().pt(space::S8).child(self.licence_line(offers, true, cx)))
                    .children(self.problem_line().map(|line| line.pt(space::S3)))
                    .child(div().debug_selector(|| "plans-sandboxes".into()).pt(space::S10).text_ui(TypeSize::Title).medium().text_color(c.text).child(HEADLINE.join(" ")))
            })
            .child(status)
            .child(
                stack()
                    .gap(if narrow { space::S3 } else { space::S5 })
                    .child(self.columns(offers, None, shared.is_some(), cx))
                    .children((!first).then(|| self.problem_line()).flatten())
                    .child(terms),
            )
            .children((licence && !first).then(|| div().pt(if narrow { space::S4 } else { space::S10 }).child(self.licence_line(offers, false, cx))))
            .children(own.map(|words| div().debug_selector(|| "plans-own-licence".into()).pt(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(words)))
            .into_any_element()
    }

    fn columns(&mut self, offers: &Availability, current: Option<&str>, shared: bool, cx: &mut Context<Self>) -> gpui::Div {
        let narrow = self.narrow();
        let width = self.width.get();
        let single = width > px(0.) && width < kuvo_ui::theme::scaled(px(600.));
        // Only a stacked plan change has neither a count to allow for nor adjacent columns.
        let reserve = !single || self.changing.is_none();
        let c = cx.theme().colors.clone();
        let pitch = if narrow { TypeSize::Small } else { TypeSize::Body };
        let lines = if single {
            1.
        } else if narrow {
            3.
        } else {
            2.
        };
        // Each column is drawn a row at a time, so a longer pitch moves the whole row down
        // together: every price, button and spec list stays level across the columns. The row
        // above the buttons (a count and its total, or "Sold out") keeps its room in every column
        // whatever is on sale, so a button never moves up into it and nothing under them jumps
        // when what's on sale changes.
        let above = ButtonSize::Large.height().max(TypeSize::Small.line_height() + TypeSize::Body.line_height());
        // (A price's own line under it keeps its room too wherever it can be said, so Monthly and
        // Yearly, and sales open or paused, put the buttons on one line: on a plan's change, or
        // where the sizes' lines differ for either billing.)
        let under = self.changing.is_some() || [Billing::Monthly, Billing::Yearly].into_iter().any(|billing| one_under(offers, billing).is_none_or(|words| words.is_empty()));
        let says_under = |plan: &PlanOffer| offers.open() && plan.available && !shared;
        let mut names = Vec::new();
        let mut rates = Vec::new();
        let mut summaries = Vec::new();
        let mut actions = Vec::new();
        let mut specs = Vec::new();
        for plan in offers.plans.iter() {
            let selector = format!("plans-tier-{}", plan.id);
            let usage = format!("plans-pitch-{}", plan.id);
            let specs_selector = format!("plans-specs-{}", plan.id);
            let name = stack()
                .debug_selector(move || selector)
                .gap(space::S2)
                .child(div().text_ui(TypeSize::Title).semibold().text_color(c.text).child(plan.price.name.clone()))
                .children(plan.pitch.clone().map(|words| div().debug_selector(move || usage).text_ui(pitch).text_color(c.text_muted).min_h(pitch.line_height() * lines).child(words)));
            // (Said of a new one: the sandbox whose plan changes may have the room all the same.)
            let offered = self.changing.is_some() && !matches!(self.buy_now(plan, offers, offers.room, current, cx), Buy::Nothing);
            let sold_out = offers.open() && !plan.available && !plan.paused && !offered;
            let rate = plan
                .shown
                .as_ref()
                .map(|shown| {
                    let b = shown.billed(self.billing);
                    stack()
                        .gap(space::S1)
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(space::S1)
                                .child(div().text_display(Display::Price).text_color(c.text).child(b.price.clone()))
                                .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(b.per.clone())),
                        )
                        .map(|d| if single {
                            d.when(!shared && (reserve || says_under(plan)), |d| {
                                d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).when(!says_under(plan), |d| d.invisible()).child(b.under.clone()))
                            })
                        } else {
                            // Both billings' lines laid in one cell, only the one said drawn: the
                            // cell is the taller one's height whichever is picked, or neither.
                            d.when(under, |d| {
                                d.child(div().grid().grid_cols(1).text_ui(TypeSize::Small).text_color(c.text_muted).children([Billing::Monthly, Billing::Yearly].map(|billing| {
                                    div()
                                        .col_start(1)
                                        .row_start(1)
                                        .when(billing != self.billing || !says_under(plan), |d| d.invisible())
                                        .child(shown.billed(billing).under.clone())
                                })))
                            })
                        })
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element());
            let (summary, button) = self.buy_row(plan, offers, offers.room, current, cx);
            let summary = summary.or_else(|| sold_out.then(|| div().debug_selector(|| "plans-sold-out".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child("Sold out").into_any_element()));
            let (summary_selector, action_selector) = (format!("plans-above-{}", plan.id), format!("plans-action-{}", plan.id));
            // Stacked sizes also keep the count's space when a size goes off sale.
            let summary = (reserve || summary.is_some()).then(|| stack().debug_selector(move || summary_selector).justify_end().when(reserve, |d| d.min_h(above)).children(summary).into_any_element());
            // (A line said in place of a button sits on the buttons' line.)
            let action = div()
                .debug_selector(move || action_selector)
                .flex()
                .flex_col()
                .justify_center()
                .when(reserve, |d| d.min_h(ButtonSize::Large.height()))
                .child(button)
                .into_any_element();
            let hardware = plan
                .shown
                .as_ref()
                .filter(|s| !s.specs.is_empty())
                .map(|shown| {
                    stack()
                        .debug_selector(move || specs_selector)
                        .gap(space::S2)
                        .child(Divider::horizontal().mb(space::S2))
                        .children(shown.specs.iter().map(|spec| {
                            div()
                                .flex()
                                .justify_between()
                                .gap(space::S2)
                                .text_ui(TypeSize::Small)
                                .child(div().text_color(c.text_muted).child(spec.label.clone()))
                                .child(div().text_color(c.text).medium().tabular().child(spec.value.clone()))
                        }))
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element());
            names.push(name.into_any_element());
            rates.push(rate);
            summaries.push(summary);
            actions.push(action);
            specs.push(hardware);
        }
        let count = names.len();
        if single {
            let mut list = stack().debug_selector(|| "plans-sizes".into()).gap(space::S3);
            for (ix, ((name, rate), ((summary, action), specs))) in names.into_iter().zip(rates).zip(summaries.into_iter().zip(actions).zip(specs)).enumerate() {
                if ix > 0 {
                    list = list.child(Divider::horizontal());
                }
                let order = stack().gap(space::S2).children(summary).child(action);
                list = list.child(stack().gap(space::S5).child(stack().gap(space::S4).child(name).child(rate).child(order)).child(specs));
            }
            return list;
        }
        let side = if narrow { space::S3 } else { space::S6 };
        let row = |cells: Vec<AnyElement>, below: Option<gpui::Pixels>| -> AnyElement {
            let mut row = div().flex().items_stretch();
            for (ix, cell) in cells.into_iter().enumerate() {
                if ix > 0 && count > 1 {
                    row = row.child(Divider::vertical().full().mx(side));
                }
                row = row.child(div().flex_1().min_w_0().when_some(below, |d, below| d.pb(below)).child(cell));
            }
            row.into_any_element()
        };
        let mut tiers = div().debug_selector(|| "plans-sizes".into()).flex().flex_col();
        let summaries: Vec<AnyElement> = summaries.into_iter().map(|summary| summary.unwrap_or_else(|| div().into_any_element())).collect();
        for (cells, below) in [(names, Some(space::S4)), (rates, Some(space::S4)), (summaries, Some(space::S2)), (actions, Some(space::S5)), (specs, None)] {
            tiers = tiers.child(row(cells, below));
        }
        tiers
    }

    /// What a size's button does now.
    fn buy_now(&self, plan: &PlanOffer, availability: &Availability, room: Option<u32>, current: Option<&str>, cx: &App) -> Buy {
        if let Some(stands) = self.stands(&plan.id, cx) {
            return stands;
        }
        match () {
            _ if self.changing.is_some() && self.changes_to(plan, availability, current, cx) == Change::Room => Buy::Switch,
            _ if self.changing.is_some() => Buy::Nothing,
            _ if !availability.open() || !plan.available => Buy::Notify { told: self.waitlisted.as_ref() == Some(&plan.id) },
            _ if room == Some(0) => Buy::Full,
            _ => Buy::Pay,
        }
    }

    /// The count and its total that go above the purchase action (none for a plan off sale), and
    /// the action.
    fn buy_row(&mut self, plan: &PlanOffer, availability: &Availability, room: Option<u32>, current: Option<&str>, cx: &mut Context<Self>) -> (Option<AnyElement>, AnyElement) {
        let id = plan.id.clone();
        let most = plan.most.or(room).unwrap_or(1).max(1);
        let count = self.count_of(&id).min(most);
        // (The licence is what can be bought: its button is the one that stands out.)
        let licence_first = !availability.open() && self.account.read(cx).licence_on_sale();
        let style = if licence_first { ButtonStyle::Secondary } else { ButtonStyle::Primary };
        let busy = self.changing_busy;
        let action = self.buy_now(plan, availability, room, current, cx);
        let billed = plan.shown.as_ref().map(|shown| shown.billed(self.billing));
        // (Several change together: what they cost together, on their own plan and on each other.)
        let together = self.changed_with(cx).len() as u32;
        let button: AnyElement = match action {
            Buy::Current { starts } => Button::new(SharedString::from(format!("plans-current-{id}")), if starts { "Starts at Renewal" } else { "Your Plan" })
                .style(ButtonStyle::Secondary)
                .size(ButtonSize::Large)
                .full_width()
                .disabled(true)
                .into_any_element(),
            Buy::Nothing => div().into_any_element(),
            Buy::Switch | Buy::Rebill | Buy::Keep => {
                let plan_id = id.clone();
                let to = match (&action, self.billing) {
                    (Buy::Rebill, Billing::Yearly) => "Yearly",
                    (Buy::Rebill, Billing::Monthly) => "Monthly",
                    _ => plan.price.name.as_str(),
                };
                let label = match action {
                    Buy::Keep => format!("Keep {to}"),
                    _ if together > 1 => format!("Switch All to {to}"),
                    _ => format!("Switch to {to}"),
                };
                Button::new(SharedString::from(format!("plans-switch-{id}")), label.clone())
                    .label_selector(format!("plans-switch-{id}-{label}"))
                    .style(style)
                    .size(ButtonSize::Large)
                    .full_width()
                    .disabled(busy)
                    .loading(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.switch(plan_id.clone(), cx)))
                    .into_any_element()
            }
            Buy::Notify { told: true } => Notice::inline(SharedString::from(format!("plans-waitlisted-{id}")), Tone::Success, "You’re on the list").into_any_element(),
            Buy::Notify { told: false } => {
                let label = if availability.open() && !plan.paused { "Tell Me When It’s Back" } else { "Notify Me" };
                let plan = id.clone();
                Button::new(SharedString::from(format!("plans-waitlist-{id}")), label)
                    .style(style)
                    .size(ButtonSize::Large)
                    .full_width()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.waitlist(plan.clone(), cx)))
                    .into_any_element()
            }
            Buy::Full => Button::new(SharedString::from(format!("plans-buy-{id}")), "Add")
                .style(style)
                .size(ButtonSize::Large)
                .full_width()
                .disabled(true)
                .tooltip("You have the most sandboxes an account can rent")
                .into_any_element(),
            Buy::Pay => {
                let label = billed.map_or_else(|| "Add".to_owned(), |price| price.buy_label(count));
                let plan = id.clone();
                Button::new(SharedString::from(format!("plans-buy-{id}")), label)
                    .style(style)
                    .size(ButtonSize::Large)
                    .full_width()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.buy(plan.clone(), count, cx)))
                    .into_any_element()
            }
        };
        if matches!(action, Buy::Current { .. } | Buy::Switch | Buy::Rebill | Buy::Keep) && together > 1 {
            let count = div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(format!("{together} sandboxes")).into_any_element();
            return (Some(self.total_row(Some(count), billed.and_then(|price| price.short_total(together)), &id, together, cx)), button);
        }
        if !matches!(action, Buy::Pay) {
            return (None, button);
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
        let total = billed.and_then(|price| price.short_total(count));
        let summary = (stepper.is_some() || total.is_some()).then(|| self.total_row(stepper.map(IntoElement::into_any_element), total, &id, count, cx));
        (summary, button)
    }

    /// How many of a size, and what they cost together.
    fn total_row(&self, many: Option<AnyElement>, total: Option<&str>, id: &str, count: u32, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let total = total.map(|amount| {
            let selector = format!("plans-total-{id}-{}-{count}", self.billing.id());
            div()
                .debug_selector(move || selector)
                .flex()
                .flex_col()
                .items_end()
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Total"))
                .child(div().text_ui(TypeSize::Body).semibold().tabular().text_color(c.text).child(amount.to_owned()))
        });
        div().flex().items_center().justify_between().gap(space::S2).children(many).children(total).into_any_element()
    }

    /// The work licence alone: a quiet row, never a fourth card. `first`: it's what's on sale.
    fn licence_line(&mut self, availability: &Availability, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let can = availability.licence_available();
        let price = availability.licence_shown.as_ref().map(|shown| shown.short(self.billing).to_owned());
        // (An account service from before Small went without it includes it with every plan.)
        let description = including(availability).map_or_else(String::new, |which| {
            let without = licensed(availability).1;
            let not = if without.is_empty() { String::new() } else { format!(", {} doesn’t", without.join(" and ")) };
            format!(" {which} it{not}.")
        });
        let description = format!("Use Kuvo for work, on any computer.{description}");
        ListRow::new("plans-licence", if first { "Work licence" } else { "Just the work licence" })
            .selector("plans-licence")
            .description(description)
            .end_slot(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S4)
                    .children(price.map(|price| div().text_ui(TypeSize::Small).medium().text_color(c.text).child(price)))
                    .map(|d| if can {
                        d.child(
                            Button::new("plans-licence-get", "Get Work Licence")
                                .style(if first { ButtonStyle::Primary } else { ButtonStyle::Outlined })
                                .size(ButtonSize::Row)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.buy_licence(cx))),
                        )
                    } else {
                        // (The waitlist takes only a sandbox's size, so there's nothing to join for
                        // the licence: it says where it stands.)
                        d.child(div().debug_selector(|| "plans-licence-off-sale".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child("Not on sale right now"))
                    }),
            )
            .in_card(true, true)
            .into_any_element()
    }
}

/// The plans that include the work licence, and those that don't, by name.
fn licensed(availability: &Availability) -> (Vec<&str>, Vec<&str>) {
    let names = |includes: bool| availability.plans.iter().filter(move |plan| plan.includes_licence == includes).map(|plan| plan.price.name.as_str()).collect();
    (names(true), names(false))
}

/// What becomes of a licence of their own once a plan includes one.
fn stops_renewing(own: &kuvo_box::plans::Subscription) -> String {
    let day = own.period_end.as_deref().and_then(super::super::long_day).unwrap_or_else(|| "the end of what you paid for".into());
    format!("yours stops renewing: it stays valid until {day} and isn’t refunded.")
}

/// Which plans include it, as a sentence starts: "Medium and Large include".
fn including(availability: &Availability) -> Option<String> {
    let (with, without) = licensed(availability);
    match with.as_slice() {
        [] => None,
        _ if without.is_empty() => Some("Every sandbox includes".into()),
        [one] => Some(format!("{one} includes")),
        _ => Some(format!("{} include", with.join(" and "))),
    }
}

/// Whether `plan` takes no more room than the sandbox's `current` one.
fn smaller(plan: &PlanOffer, availability: &Availability, current: Option<&str>) -> bool {
    current.and_then(|id| availability.plan(id)).is_some_and(|now| plan.id != now.id && plan.units > 0. && plan.units <= now.units)
}

/// Under a sandbox's change of plan: why a bigger plan can't be picked now, if one can't.
fn not_now(availability: &Availability, current: Option<&str>, to: impl Fn(&PlanOffer) -> Change) -> Option<String> {
    let others = || availability.plans.iter().filter(|plan| Some(plan.id.as_str()) != current);
    let bigger = || others().filter(|plan| !smaller(plan, availability, current));
    let off: Vec<&PlanOffer> = bigger().filter(|plan| to(plan) != Change::Room).collect();
    if off.is_empty() {
        return None;
    }
    let paused = off.iter().all(|plan| to(plan) == Change::Paused);
    if off.len() < bigger().count() {
        let names = off.iter().map(|plan| plan.price.name.as_str()).collect::<Vec<_>>().join(" and ");
        return Some(if paused { format!("{names} isn’t on sale right now.") } else { format!("There isn’t room for {names} right now.") });
    }
    let why = if paused { "Bigger plans aren’t on sale right now." } else { "There isn’t room for a bigger plan right now." };
    Some(if others().any(|plan| smaller(plan, availability, current)) { format!("{why} You can still pick a smaller one.") } else { why.into() })
}
