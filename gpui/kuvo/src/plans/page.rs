//! Computers › Plans (#5112, the user's pick 1B): the plans and only the licence as one list to pick
//! from, nothing picked at first, one Continue to Payment; signing in only then, with a code sent by
//! email; and the wait while checkout is open in the browser. Opened for one sandbox, it changes
//! that sandbox's plan instead. Prices, sizes, the licence and every refusal are the box's.

use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::accounts::said;
use kuvo_box::plans::{Availability, Billing, Challenge, Checkout, CheckoutState, PlanOffer, Price};
use kuvo_ui::{
    ActiveTheme, StyledType, TypeSize,
    button::{Button, ButtonSize},
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use super::{Account, Held, money, per, size};
use crate::areas::Reading;

const HEADLINE: &str = "Keep your agents working while your computers sleep";
const WHAT: &str = "A sandbox is a Linux computer Kuvo runs for you. It joins your setup like your own computers, so sessions and bots go on day and night.";
const LICENCE_WHY: &str = "Kuvo is free for personal use. For your job or for clients, you need a work licence: one per person, on all your computers.";
const LAUNCH: &str = "Subscribe at a launch price and keep it as long as you stay subscribed.";
const SMALL_PRINT: &str = "You pay in your browser through Creem; card details never reach Kuvo. Prices before tax. Cancel any time and keep what you paid for to its end.";

/// What's picked: a sandbox's plan (by id), or only the licence.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Plan(String),
    Licence,
}

/// What signing in is for: the purchase picked, or being told when a plan is back.
#[derive(Clone)]
enum After {
    Buy,
    Waitlist(String),
}

/// Where the purchase is.
enum Step {
    Choosing,
    /// Signing in first: this sign-in's key (the same for retries of one send), what it's for,
    /// the code sent (where it was), what the box refused.
    SignIn { key: String, after: After, challenge: Option<Challenge>, busy: bool, problem: Option<String> },
    /// Asking the box for a checkout.
    Opening,
    /// Checkout is open in the browser; how it stands, as the box last said, and why it couldn't
    /// be read where it couldn't.
    Paying { checkout: Checkout, state: CheckoutState, problem: Option<String> },
}

pub enum PlansEvent {
    /// Paid: a sandbox (it shows among your computers, getting ready) or the licence.
    Paid { sandbox: bool },
    /// A sandbox's plan was changed: back to its page.
    Changed,
}

pub struct PlansView {
    account: Entity<Account>,
    billing: Billing,
    choice: Option<Choice>,
    /// A sandbox's subscription whose plan this changes (none: a new purchase).
    changing: Option<String>,
    step: Step,
    /// What the box refused on the page itself, in its words.
    problem: Option<String>,
    /// The plans you'll be told about when they're back.
    waitlisted: Vec<String>,
    email: Entity<TextField>,
    code: Entity<TextField>,
    focus: FocusHandle,
    /// The field that takes the keyboard next (the email as signing in opens, then the code).
    focus_next: Option<Entity<TextField>>,
    /// A sandbox's plan change under way.
    changing_busy: bool,
    /// The address checkout last opened (tests read it; the app opens it in the browser).
    pub opened: Option<String>,
    work: Option<Task<()>>,
    /// A checkout let go, on its own so nothing asked next drops it.
    release: Option<Task<()>>,
    poll: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PlansEvent> for PlansView {}

impl PlansView {
    pub fn new(account: Entity<Account>, cx: &mut Context<Self>) -> PlansView {
        let email = cx.new(|cx| TextField::new(cx).placeholder("you@example.com").submits_on_enter(true));
        let code = cx.new(|cx| TextField::new(cx).placeholder("8-character code").submits_on_enter(true));
        let typed = cx.subscribe(&email, |this: &mut PlansView, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.send_code(cx),
            TextFieldEvent::Cancel => this.close(cx),
            TextFieldEvent::Changed => cx.notify(),
        });
        let coded = cx.subscribe(&code, |this: &mut PlansView, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.verify(cx),
            TextFieldEvent::Cancel => this.close(cx),
            TextFieldEvent::Changed => cx.notify(),
        });
        let observed = cx.observe(&account, |_, _, cx| cx.notify());
        PlansView {
            account,
            billing: Billing::Monthly,
            choice: None,
            changing: None,
            step: Step::Choosing,
            problem: None,
            waitlisted: Vec::new(),
            email,
            code,
            focus: cx.focus_handle(),
            focus_next: None,
            changing_busy: false,
            opened: None,
            work: None,
            release: None,
            poll: None,
            _subscriptions: vec![typed, coded, observed],
        }
    }

    /// Opened again: for a new purchase, or to change `subscription`'s plan. Nothing picked.
    pub fn open_for(&mut self, changing: Option<String>, cx: &mut Context<Self>) {
        if self.changing != changing {
            self.choice = None;
            self.problem = None;
        }
        if let Some(subscription) = changing.as_deref().and_then(|id| self.account.read(cx).subscription(id).cloned()) {
            self.billing = subscription.billing;
        }
        self.changing = changing;
        self.account.update(cx, |account, cx| account.refresh(cx));
        cx.notify();
    }

    pub fn pick(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        self.choice = choice;
        cx.notify();
    }

    pub fn set_billing(&mut self, billing: Billing, cx: &mut Context<Self>) {
        self.billing = billing;
        cx.notify();
    }

    /// Whether a sheet is open over the page (sign-in or the wait), by its name.
    pub fn sheet(&self) -> Option<&'static str> {
        match self.step {
            Step::Choosing => None,
            Step::SignIn { .. } => Some("sign-in"),
            Step::Opening | Step::Paying { .. } => Some("paying"),
        }
    }

    fn client(&self, cx: &App) -> (kuvo_box::BoxClient, bool) {
        let account = self.account.read(cx);
        (account.client().clone(), account.live())
    }

    /// Runs `work` against the box (off this thread in the app), then `then` with its answer.
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&kuvo_box::BoxClient) -> kuvo_box::Result<T> + Send + 'static, then: impl FnOnce(&mut Self, kuvo_box::Result<T>, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let (client, live) = self.client(cx);
        if !live {
            let done = work(&client);
            return then(self, done, cx);
        }
        self.work = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
    }

    /// Continue to Payment: signed in, to checkout; else signing in first.
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.choice.clone() else { return };
        // (Nothing is bought while sales are paused, whatever was picked before.)
        if !self.on_sale(cx) {
            return;
        }
        self.problem = None;
        if let Some(subscription) = self.changing.clone() {
            let Choice::Plan(plan) = choice else { return };
            let billing = self.billing;
            self.changing_busy = true;
            cx.notify();
            return self.run(move |client| client.change_subscription(&subscription, Some(&plan), billing), |this, done, cx| {
                this.changing_busy = false;
                match done {
                    Ok(_) => {
                        this.account.update(cx, |account, cx| account.refresh(cx));
                        cx.emit(PlansEvent::Changed);
                    }
                    Err(error) => this.problem = Some(said(&error)),
                }
                cx.notify();
            }, cx);
        }
        if !self.account.read(cx).signed_in() {
            return self.sign_in_first(After::Buy, cx);
        }
        self.checkout(cx);
    }

    fn on_sale(&self, cx: &App) -> bool {
        self.account.read(cx).on_sale()
    }

    fn sign_in_first(&mut self, after: After, cx: &mut Context<Self>) {
        self.step = Step::SignIn { key: kuvo_box::ids::sign_in(), after, challenge: None, busy: false, problem: None };
        self.code.update(cx, |field, cx| field.set_text("", cx));
        self.focus_next = Some(self.email.clone());
        cx.notify();
    }

    fn send_code(&mut self, cx: &mut Context<Self>) {
        let email = self.email.read(cx).text().trim().to_owned();
        let Step::SignIn { key, busy, problem, .. } = &mut self.step else { return };
        if email.is_empty() || *busy {
            return;
        }
        *busy = true;
        *problem = None;
        // (This sign-in's key: a send tried again is the same send; a new sign-in, a new one.)
        let key = key.clone();
        cx.notify();
        self.run(move |client| client.sign_in_start(&email, &key), |this, done, cx| {
            if let Step::SignIn { challenge, busy, problem, .. } = &mut this.step {
                *busy = false;
                match done {
                    Ok(sent) => {
                        *challenge = Some(sent);
                        this.focus_next = Some(this.code.clone());
                    }
                    Err(error) => *problem = Some(said(&error)),
                }
            }
            cx.notify();
        }, cx);
    }

    fn verify(&mut self, cx: &mut Context<Self>) {
        let code = self.code.read(cx).text().trim().to_owned();
        let Step::SignIn { challenge: Some(challenge), busy, problem, .. } = &mut self.step else { return };
        if code.is_empty() || *busy {
            return;
        }
        *busy = true;
        *problem = None;
        let id = challenge.challenge_id.clone();
        cx.notify();
        self.run(move |client| client.sign_in_verify(&id, &code), |this, done, cx| {
            // (Cancelled meanwhile: signed in, and nothing more.)
            let Step::SignIn { after, .. } = &this.step else {
                this.account.update(cx, |account, cx| account.refresh(cx));
                return cx.notify();
            };
            let after = after.clone();
            match done {
                Ok(_) => {
                    this.account.update(cx, |account, cx| account.refresh(cx));
                    match after {
                        After::Buy => this.checkout(cx),
                        After::Waitlist(plan) => {
                            this.step = Step::Choosing;
                            this.choice = None;
                            this.join_waitlist(plan, cx);
                        }
                    }
                }
                Err(error) => {
                    if let Step::SignIn { busy, problem, .. } = &mut this.step {
                        *busy = false;
                        *problem = Some(said(&error));
                    }
                    // (Typed again from the start, as the box's words ask.)
                    this.code.update(cx, |field, cx| field.set_text("", cx));
                    this.focus_next = Some(this.code.clone());
                }
            }
            cx.notify();
        }, cx);
    }

    /// Asks the box for a checkout, opens it in the browser and waits for it.
    fn checkout(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.choice.clone() else { return };
        let billing = self.billing;
        self.step = Step::Opening;
        cx.notify();
        self.run(move |client| match &choice {
            Choice::Plan(plan) => client.hold(plan, billing),
            Choice::Licence => client.licence_checkout(billing),
        }, |this, done, cx| {
            match done {
                Ok(checkout) => {
                    this.open(&checkout.url, cx);
                    this.step = Step::Paying { checkout, state: CheckoutState::Pending, problem: None };
                    this.watch(cx);
                }
                Err(error) => {
                    this.step = Step::Choosing;
                    this.problem = Some(said(&error));
                }
            }
            cx.notify();
        }, cx);
    }

    fn open(&mut self, url: &str, cx: &mut Context<Self>) {
        self.opened = Some(url.to_owned());
        if self.account.read(cx).live() {
            // (Opened as given: a checkout's address is never marked.)
            kuvo_ui::links::open(url, kuvo_ui::links::Place::SignIn, cx);
        }
    }

    /// Reads how the checkout stands every few seconds while it's open (in the app).
    fn watch(&mut self, cx: &mut Context<Self>) {
        if !self.account.read(cx).live() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                let Ok(Some((client, id))) = this.update(cx, |this, cx| match &this.step {
                    Step::Paying { checkout, state: CheckoutState::Pending, .. } => Some((this.client(cx).0, checkout.id.clone())),
                    _ => None,
                }) else { break };
                let state = cx.background_executor().spawn(async move { client.checkout_state(&id) }).await;
                if this.update(cx, |this, cx| this.take_state(state, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Reads how the checkout stands now (the app's return from the browser, tests).
    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        let Step::Paying { checkout, .. } = &self.step else { return };
        let id = checkout.id.clone();
        self.run(move |client| client.checkout_state(&id), |this, state, cx| this.take_state(state, cx), cx);
    }

    fn take_state(&mut self, read: kuvo_box::Result<CheckoutState>, cx: &mut Context<Self>) {
        let Step::Paying { state, problem, .. } = &mut self.step else { return };
        let now = match read {
            Ok(now) => now,
            // Refused (the checkout's gone, or the setup was signed out): said, and no longer read.
            Err(error @ kuvo_box::Error::Refused(_)) => {
                *problem = Some(said(&error));
                self.poll = None;
                return cx.notify();
            }
            // (Not reached this time: read again on the next turn.)
            Err(_) => return,
        };
        *problem = None;
        *state = now;
        if now == CheckoutState::Paid {
            let sandbox = matches!(self.choice, Some(Choice::Plan(_)));
            self.step = Step::Choosing;
            self.choice = None;
            self.poll = None;
            self.account.update(cx, |account, cx| account.refresh(cx));
            cx.emit(PlansEvent::Paid { sandbox });
        }
        cx.notify();
    }

    /// Cancel: a checkout under way is let go (nothing was paid), and the sheet closes.
    fn close(&mut self, cx: &mut Context<Self>) {
        // (What was asked meanwhile is let go: a sign-in or checkout still on its way opens nothing.)
        self.work = None;
        if let Step::Paying { checkout, state: CheckoutState::Pending, .. } = &self.step {
            let id = checkout.id.clone();
            let (client, live) = self.client(cx);
            if live {
                self.release = Some(cx.background_executor().spawn(async move { client.release_checkout(&id).ok(); }));
            } else {
                client.release_checkout(&id).ok();
            }
        }
        self.step = Step::Choosing;
        self.poll = None;
        cx.notify();
    }

    fn waitlist(&mut self, plan: String, cx: &mut Context<Self>) {
        if !self.account.read(cx).signed_in() {
            // (Told by email: the account's, so signing in first, then only that.)
            return self.sign_in_first(After::Waitlist(plan), cx);
        }
        self.join_waitlist(plan, cx);
    }

    pub fn join_waitlist(&mut self, plan: String, cx: &mut Context<Self>) {
        let joined = plan.clone();
        self.run(move |client| client.join_waitlist(&plan), move |this, done, cx| {
            match done {
                Ok(()) => this.waitlisted.push(joined),
                Err(error) => this.problem = Some(said(&error)),
            }
            cx.notify();
        }, cx);
    }

    // MARK: Drawing

    fn headline(&self, changing: Option<&str>, cx: &App) -> gpui::Div {
        let c = &cx.theme().colors;
        let (title, line) = match changing {
            Some(name) => (format!("Change {name}’s plan"), "It keeps its sessions, bots and files.".to_owned()),
            None => (HEADLINE.to_owned(), WHAT.to_owned()),
        };
        div()
            .pt(space::S10)
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(div().debug_selector(|| "plans-headline".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
            .child(div().max_w(px(620.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(line))
    }

    /// Monthly or Yearly, with the year's saving said plainly while Monthly is picked.
    fn billing_switch(&self, saving: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let segment = |id: &'static str, label: &'static str, billing: Billing, cx: &mut Context<Self>| {
            let picked = self.billing == billing;
            div()
                .id(id)
                .debug_selector(move || format!("{id}{}", if picked { "-picked" } else { "" }))
                .px(space::S3)
                .h(px(26.))
                .flex()
                .items_center()
                .rounded(radius::SMALL)
                .text_ui(TypeSize::Small)
                .when(picked, |d| d.bg(c.card).text_color(c.text).medium().shadow(cx.theme().card_shadow()))
                .when(!picked, |d| d.text_color(c.text_muted).cursor_pointer().hover(|d| d.text_color(c.text)))
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_billing(billing, cx)))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S3)
            .children(saving.filter(|_| self.billing == Billing::Monthly).map(|saving| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(saving)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .p(px(2.))
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .child(segment("plans-monthly", "Monthly", Billing::Monthly, cx))
                    .child(segment("plans-yearly", "Yearly", Billing::Yearly, cx)),
            )
            .into_any_element()
    }

    /// One option to pick: its radio, name and line, and on the right its price (or why it can't be
    /// picked, or its own button).
    #[allow(clippy::too_many_arguments)]
    fn option(&self, id: String, name: String, line: String, right: AnyElement, pick: Option<Choice>, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let picked = pick.is_some() && self.choice == pick;
        let radio = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(radius::PILL)
            .border_1()
            .border_color(if picked { c.accent } else { c.border_strong })
            .when(picked, |d| d.child(div().size(px(8.)).rounded(radius::PILL).bg(c.accent)));
        let selector = if picked { format!("{id}-picked") } else { id.clone() };
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .w_full()
            .flex()
            .items_start()
            .gap(space::S3)
            .px(space::S5)
            .py(space::S4)
            .when(!last, |d| d.border_b_1().border_color(c.border))
            .when(first, |d| d.rounded_t(radius::POPOVER))
            .when(last, |d| d.rounded_b(radius::POPOVER))
            .when(picked, |d| d.bg(c.selected))
            .when_some(pick.clone(), |d, pick| {
                d.cursor_pointer().hover(move |d| d.bg(if picked { c.selected } else { c.hover })).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(Some(pick.clone()), cx)))
            })
            .when(pick.is_some(), |d| d.child(div().pt(px(2.)).child(radio)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(name))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)),
            )
            .child(right)
            .into_any_element()
    }

    /// A price for the billing picked, and "Launch price" where the box says it is one.
    fn price(&self, price: &Price, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .flex()
            .flex_none()
            .items_baseline()
            .gap(space::S1)
            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(money(price.cents(self.billing), &price.currency)))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(per(self.billing)))
            .when(price.launch_price, |d| d.child(div().debug_selector(|| "plans-launch-price".into()).pl(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child("Launch price")))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_option(&mut self, plan: &PlanOffer, first: bool, last: bool, current: Option<&str>, open: bool, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let mut line = size(plan.cpus, plan.memory_gb, plan.disk_gb).unwrap_or_default();
        if plan.includes_licence {
            line = if line.is_empty() { "Work licence included".into() } else { format!("{line} · work licence included") };
        }
        let id = format!("plans-pick-{}", plan.id);
        let is_current = current == Some(plan.id.as_str());
        let quiet = |words: &str| div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(words.to_owned()).into_any_element();
        let (right, pick) = if is_current {
            (quiet("Current plan"), None)
        } else if !open {
            // Not on sale yet: its price, nothing to pick.
            (not_on_sale(self.price(&plan.price, cx), cx), None)
        } else if !plan.available {
            let told = self.waitlisted.contains(&plan.id);
            let right = if told {
                quiet("We’ll email you")
            } else {
                let plan_id = plan.id.clone();
                div().flex_none().child(Button::new(SharedString::from(format!("plans-waitlist-{}", plan.id)), "Tell Me When It’s Back").size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.waitlist(plan_id.clone(), cx)))).into_any_element()
            };
            (div().flex().flex_none().items_center().gap(space::S3).child(quiet("Sold out")).child(right).into_any_element(), None)
        } else if full && current.is_none() {
            (self.price(&plan.price, cx), None)
        } else {
            (self.price(&plan.price, cx), Some(Choice::Plan(plan.id.clone())))
        };
        self.option(id, plan.price.name.clone(), line, right, pick, first, last, cx)
    }

    fn page(&mut self, availability: &Availability, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let held = account.licence_now();
        let own_licence = matches!(held, Held::Own(_));
        let changing = self.changing.as_deref().and_then(|id| account.subscription(id)).and_then(|subscription| subscription.sandbox.clone());
        let changing_name = changing.as_ref().map(|sandbox| sandbox.name.clone().unwrap_or_else(|| "this sandbox".into()));
        let rented = account.sandboxes().len() as u32;
        let full = availability.sandbox_limit.is_some_and(|limit| rented >= limit);
        let open = availability.open();
        // The year's saving, from the prices: "Yearly: 2 months free".
        let saving = availability.plans.iter().filter(|plan| plan.price.monthly_cents > 0).min_by_key(|plan| plan.price.monthly_cents).and_then(|plan| {
            let months = (plan.price.yearly_cents as f64 / plan.price.monthly_cents as f64).round() as i64;
            (months < 12 && months > 0).then(|| format!("Yearly: {} months free", 12 - months))
        });
        let plans: Vec<PlanOffer> = availability.plans.clone();
        // (Said once, under the plans, when any price shown is a launch price.)
        let launch = plans.iter().any(|plan| plan.price.launch_price) || (self.changing.is_none() && held == Held::None && availability.licence.launch_price);
        let count = plans.len();
        let current = changing.as_ref().map(|sandbox| sandbox.plan.clone());
        let rows: Vec<AnyElement> = plans.iter().enumerate().map(|(ix, plan)| self.plan_option(plan, ix == 0, ix + 1 == count, current.as_deref(), open, full, cx)).collect();
        let licence = (self.changing.is_none()).then(|| {
            let price = &availability.licence;
            let (line, right, pick) = match &held {
                Held::None if !open => (LICENCE_WHY.to_owned(), not_on_sale(self.price(price, cx), cx), None),
                Held::None => (LICENCE_WHY.to_owned(), self.price(price, cx), Some(Choice::Licence)),
                _ => ("It covers you on all your computers.".to_owned(), div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child("You have one").into_any_element(), None),
            };
            let name = if price.name.is_empty() { "Work Licence".to_owned() } else { price.name.clone() };
            self.option("plans-pick-licence".into(), name, line, right, pick, true, true, cx)
        });
        // What you'll pay, said exactly, beside the one button.
        let picked = self.choice.as_ref().filter(|_| open).and_then(|choice| match choice {
            Choice::Plan(id) => availability.plan(id).map(|plan| {
                let ends = (plan.includes_licence && own_licence && self.changing.is_none()).then_some("Your separate work licence then ends, so you don’t pay for it twice.");
                (format!("{} sandbox", plan.price.name), money(plan.price.cents(self.billing), &plan.price.currency), ends)
            }),
            Choice::Licence => Some(("Work licence".to_owned(), money(availability.licence.cents(self.billing), &availability.licence.currency), None)),
        });
        let billed = match self.billing {
            Billing::Monthly => "billed monthly",
            Billing::Yearly => "billed yearly",
        };
        let hint = if !open && self.changing.is_some() {
            "Plans can’t be changed while they’re not on sale.".to_owned()
        } else if !open {
            String::new()
        } else if full && self.changing.is_none() {
            format!("You have the most sandboxes an account can rent ({rented}).")
        } else if self.changing.is_some() {
            "Pick its new plan.".to_owned()
        } else {
            "Pick a plan, or only the licence.".to_owned()
        };
        let button_label = if self.changing.is_some() { "Change Plan" } else { "Continue to Payment" };
        let busy = self.changing_busy;
        // Not on sale yet: one way to hear when it is, in place of paying (the cheapest plan's
        // waitlist, the first to fit). Changing a sandbox's plan keeps its own button.
        let waitlist_plan = (!open && self.changing.is_none()).then(|| availability.plans.iter().min_by_key(|plan| plan.price.monthly_cents).map(|plan| plan.id.clone())).flatten();
        let action = match waitlist_plan {
            Some(plan) if self.waitlisted.contains(&plan) => div().debug_selector(|| "plans-waitlisted".into()).flex_none().text_ui(TypeSize::Body).text_color(c.text_muted).child("We’ll email you").into_any_element(),
            Some(plan) => div()
                .debug_selector(|| "plans-waitlist".into())
                .child(Button::new("plans-waitlist", "Tell Me When It’s On Sale").primary().size(ButtonSize::Large).on_click(cx.listener(move |this, _, _, cx| this.waitlist(plan.clone(), cx))))
                .into_any_element(),
            None => div()
                .debug_selector(|| "plans-continue".into())
                .child(Button::new("plans-continue", button_label).primary().size(ButtonSize::Large).disabled(self.choice.is_none() || busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.go_on(cx))))
                .into_any_element(),
        };
        let summary = div()
            .pt(space::S6)
            .flex()
            .items_center()
            .gap(space::S4)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().debug_selector(|| "plans-summary".into()).text_ui(TypeSize::Body).text_color(if picked.is_some() { c.text } else { c.text_muted }).child(match &picked {
                        Some((what, price, _)) => format!("{what}, {price} {}, {billed}", per(self.billing)),
                        None => hint,
                    }))
                    .children(picked.as_ref().and_then(|(_, _, extra)| *extra).map(|extra| div().debug_selector(|| "plans-licence-ends".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(extra))),
            )
            .child(action);
        let problem = self.problem.clone().map(|problem| div().debug_selector(|| "plans-problem".into()).pt(space::S3).text_ui(TypeSize::Small).text_color(c.danger).child(problem));
        div()
            .flex()
            .flex_col()
            .child(self.headline(changing_name.as_deref(), cx))
            .child(div().pt(space::S8).pb(space::S3).flex().justify_end().child(self.billing_switch(saving, cx)))
            .child(card(cx).debug_selector(|| "plans-list".into()).children(rows))
            .when(launch, |d| d.child(div().debug_selector(|| "plans-launch-line".into()).pt(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(LAUNCH)))
            .when_some(licence, |d, licence| d.child(div().pt(space::S6).pb(space::S2).text_ui(TypeSize::Body).text_color(c.text_muted).child("Or Only the Licence")).child(card(cx).child(licence)))
            .child(summary)
            .children(problem)
            .when(self.changing.is_none(), |d| d.child(div().pt(space::S6).text_ui(TypeSize::Caption).text_color(c.text_faint).child(SMALL_PRINT)))
            .into_any_element()
    }

    /// The sheet over the page: signing in, or the wait while checkout is open.
    fn sheet_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let frame = |id: &'static str, cx: &App| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .occlude()
                .w(px(420.))
                .flex()
                .flex_col()
                .gap(space::S4)
                .p(space::S6)
                .rounded(radius::CARD)
                .bg(cx.theme().colors.elevated)
                .border_1()
                .border_color(cx.theme().colors.border)
                .shadow(cx.theme().elevated_shadow())
        };
        let title = |words: &str| div().text_ui(TypeSize::Body).medium().text_color(c.text).child(words.to_owned());
        let words = |words: String| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words);
        let what = self.choice.as_ref().map(|choice| match choice {
            Choice::Plan(id) => {
                let account = self.account.read(cx);
                format!("the {} sandbox, {}", account.plan_name(id), account.plan_price(id, self.billing).unwrap_or_default())
            }
            Choice::Licence => match &self.account.read(cx).availability {
                Reading::Ready(availability) => format!("the work licence, {} {}", money(availability.licence.cents(self.billing), &availability.licence.currency), per(self.billing)),
                _ => "the work licence".to_owned(),
            },
        });
        let card = match &self.step {
            Step::Choosing => return None,
            Step::SignIn { challenge, busy, problem, after, .. } => {
                let busy = *busy;
                let sent = challenge.is_some();
                let (line, field, go, act): (String, Entity<TextField>, &str, fn(&mut PlansView, &mut Context<PlansView>)) = if sent {
                    (format!("We sent a code to {}. It’s 8 characters.", self.email.read(cx).text().trim()), self.code.clone(), "Sign In", |this, cx| this.verify(cx))
                } else {
                    (match after {
                        After::Waitlist(_) if !self.on_sale(cx) => "Your email, to tell you when it’s on sale.".to_owned(),
                        After::Waitlist(_) => "Your email, to tell you when it’s back.".to_owned(),
                        After::Buy => "Your email, for your receipts and to sign in on your other computers. Kuvo stays free for personal use.".to_owned(),
                    }, self.email.clone(), "Send Code", |this, cx| this.send_code(cx))
                };
                let ready = !field.read(cx).text().trim().is_empty();
                frame("plans-sign-in", cx)
                    .child(title(if sent { "Enter the code" } else { "Sign in to continue" }))
                    .child(words(line))
                    .child(field)
                    .children(problem.clone().map(|problem| div().debug_selector(|| "plans-sign-in-problem".into()).text_ui(TypeSize::Small).text_color(c.danger).child(problem)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(div().flex_1())
                            .child(Button::new("plans-sign-in-cancel", "Cancel").ghost().on_click(cx.listener(|this, _, _, cx| this.close(cx))))
                            .child(div().debug_selector(|| "plans-sign-in-go".into()).child(Button::new("plans-sign-in-go", go).primary().disabled(!ready || busy).loading(busy).on_click(cx.listener(move |this, _, _, cx| act(this, cx))))),
                    )
            }
            Step::Opening => frame("plans-paying", cx).child(title("Opening checkout…")).child(words("It opens in your browser.".into())),
            Step::Paying { checkout, state, problem } => {
                let url = checkout.url.clone();
                let (head, line, again) = match state {
                    CheckoutState::Pending => ("Finish paying in your browser", format!("Checkout for {}, is open there. This window moves on once you’ve paid.", what.unwrap_or_default()), "Open Again"),
                    CheckoutState::Declined => ("Your card was declined", "Nothing was charged. You can try again with another card.".to_owned(), "Try Again"),
                    CheckoutState::Cancelled => ("Checkout was cancelled", "Nothing was charged.".to_owned(), "Start Again"),
                    CheckoutState::Expired => ("Checkout timed out", "Nothing was charged. Start again when you’re ready.".to_owned(), "Start Again"),
                    CheckoutState::Paid => return None,
                };
                let pending = *state == CheckoutState::Pending;
                frame("plans-paying", cx)
                    .child(div().debug_selector(move || format!("plans-paying-{head}")).child(title(head)))
                    .child(words(line))
                    .children(problem.clone().map(|problem| div().debug_selector(|| "plans-paying-problem".into()).text_ui(TypeSize::Small).text_color(c.danger).child(problem)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(div().flex_1())
                            .child(div().debug_selector(|| "plans-paying-cancel".into()).child(Button::new("plans-paying-cancel", if pending { "Cancel" } else { "Close" }).ghost().on_click(cx.listener(|this, _, _, cx| this.close(cx)))))
                            .child(div().debug_selector(|| "plans-paying-again".into()).child(Button::new("plans-paying-again", again).on_click(cx.listener(move |this, _, _, cx| {
                                if pending { this.open(&url, cx) } else { this.checkout(cx) }
                            })))),
                    )
            }
        };
        Some(crate::overlay::sheet(
            "plans-sheet",
            card.track_focus(&self.focus),
            // (Opening checkout has no Cancel: nothing to close there.)
            crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                if !matches!(this.step, Step::Opening) {
                    this.close(cx);
                }
            }),
            cx,
        ))
    }
}

/// A price, marked as not on sale yet.
fn not_on_sale(price: AnyElement, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_baseline()
        .gap(space::S3)
        .child(price)
        .child(div().debug_selector(|| "plans-not-on-sale".into()).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child("Not on sale yet"))
        .into_any_element()
}

/// A card that holds rows.
pub(crate) fn card(cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div().w_full().flex().flex_col().rounded(radius::POPOVER).bg(c.card).shadow(cx.theme().card_shadow())
}

impl Render for PlansView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some(field) = self.focus_next.take() {
            let handle = gpui::Focusable::focus_handle(field.read(cx), cx);
            window.focus(&handle, cx);
        }
        let account = self.account.read(cx);
        let body: AnyElement = if !account.supported {
            quiet_page("plans-unsupported", "Plans come with the next Kuvo update on your main computer.", cx)
        } else {
            match account.availability.clone() {
                Reading::NotYet => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("plans-loading", "Loading plans…")).into_any_element(),
                Reading::Failed(why) => quiet_page("plans-failed", &format!("Plans couldn’t be read: {why}"), cx),
                Reading::Ready(availability) => {
                    let page = self.page(&availability, cx);
                    div().id("plans-scroll").size_full().overflow_y_scroll().child(div().w_full().flex().justify_center().px(space::S8).pb(space::S10).child(div().w_full().max_w(px(680.)).child(page))).into_any_element()
                }
            }
        };
        div().id("plans-page").debug_selector(|| "plans-page".into()).relative().size_full().bg(c.sidebar).child(body).children(self.sheet_view(cx))
    }
}

fn quiet_page(selector: &'static str, words: &str, cx: &App) -> AnyElement {
    div().debug_selector(move || selector.into()).size_full().flex().items_center().justify_center().px(space::S8).text_ui(TypeSize::Body).text_color(cx.theme().colors.text_muted).child(words.to_owned()).into_any_element()
}
