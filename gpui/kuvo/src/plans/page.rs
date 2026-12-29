//! Plans: for a new purchase the sizes, each with its own count and buy button, and the licence on
//! its own (`storefront`); signing in only then, with a code sent by email; and the wait while
//! checkout is open in the browser. Opened for one sandbox, it changes that sandbox's plan instead
//! (`storefront`). Plans, prices, sizes, their words, how many more can be rented, the licence and
//! every refusal are the box's.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription,
    Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::accounts::said;
use kuvo_box::plans::{Billing, Checkout, CheckoutRead, CheckoutState};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StatusMark, StyledType as _, TypeSize,
    button::Button,
    small::spinner,
    theme::{scaled, space},
};

use super::{Account, sign_in::{Outcome, Sheet}};
use reservation::Kept;
use crate::areas::Reading;

mod reservation;
mod storefront;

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
    SignIn(Sheet),
    /// Asking the box for a checkout.
    Opening,
    /// How checkout stands, as the box last said, and its spot. Only reopening and payment show timed
    /// feedback. `unheard`: the last look got no answer.
    Paying { checkout: Checkout, state: CheckoutState, kept: Option<Kept>, unheard: bool, feedback: Option<Task<()>> },
    /// The box refused to read the checkout. Payment might have succeeded.
    Unconfirmed(String),
    /// Yours now, till the sandbox is among your computers and its page opens. `late`: that takes
    /// longer than it does as a rule. `granted`: given, so nothing was paid.
    Arriving { late: bool, granted: bool, _wait: Task<()> },
}

pub enum PlansEvent {
    /// A checkout for a sandbox starts: any that runs from here on may be the one it pays for.
    Buying,
    /// Paid: a sandbox (awaited here till it's among your computers, getting ready).
    Paid,
    /// The licence was paid for, and the account was read again since.
    Licensed,
    /// A sandbox's plan was changed: back to its page.
    Changed,
}

/// How often an open checkout is read.
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// How long a sandbox just paid for usually has to be among your computers by: about ten seconds,
/// so past this it's said that it takes longer.
const ARRIVES_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);
/// The status that says it was asked too often, and perhaps when to ask again.
const TOO_OFTEN: u16 = 429;

/// How long to wait before a checkout just `read` is read again: as long as it asks, up to a few minutes.
fn next_check(read: &kuvo_box::Result<CheckoutRead>) -> std::time::Duration {
    match read {
        Err(kuvo_box::Error::Refused(refusal)) if refusal.status == TOO_OFTEN => std::time::Duration::from_secs(refusal.retry_after.unwrap_or(60).clamp(3, 300)),
        _ => CHECK_EVERY,
    }
}

pub struct PlansView {
    account: Entity<Account>,
    billing: Billing,
    /// Whether someone picked that; till then it follows the plan being changed.
    billing_picked: bool,
    choice: Option<Choice>,
    /// A sandbox's subscription whose plan this changes (none: a new purchase).
    changing: Option<String>,
    step: Step,
    /// What the box refused on the page itself, in its words.
    problem: Option<String>,
    /// A checkout was cancelled here: its page in the browser can still be paid, which is said.
    left_open: bool,
    /// The plan you'll be told about when it's back: the waitlist keeps one, the last asked for.
    waitlisted: Option<String>,
    focus: FocusHandle,
    /// A sandbox's plan change under way.
    changing_busy: bool,
    /// How many of each size its stepper says, by plan.
    counts: std::collections::HashMap<String, u32>,
    /// How many of the size picked are being bought.
    count: u32,
    /// The ended sandbox being brought back (Resubscribe), instead of a new one.
    resubscribing: Option<String>,
    /// The checkout just paid, where whoever paid may be asked how they heard about Kuvo.
    ask: Option<String>,
    /// The licence was paid for: "Payment received" stays till the account says what's held.
    settling: bool,
    /// The store's width as last drawn: narrower than three sizes across, they stack.
    width: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    /// The address checkout last opened (tests read it; the app opens it in the browser).
    pub opened: Option<String>,
    work: Option<Task<()>>,
    /// A checkout let go, on its own so nothing asked next drops it.
    release: Option<Task<()>>,
    poll: Option<Task<()>>,
    /// How long until the checkout's read again.
    next_check: std::time::Duration,
    /// Draws the time left again each second while a spot is reserved.
    ticks: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PlansEvent> for PlansView {}

impl PlansView {
    pub fn new(account: Entity<Account>, cx: &mut Context<Self>) -> PlansView {
        let observed = cx.observe(&account, |this, _, cx| {
            this.follow_billing(cx);
            this.settle(cx);
            cx.notify();
        });
        // (Kuvo quits: a spot nobody waits for any more is given back. Paid all the same, the sandbox comes.)
        let quits = cx.on_app_quit(|this, cx| {
            let (client, _) = this.client(cx);
            let release = this.unpaid().map(|id| cx.background_executor().spawn(async move { client.release_checkout(&id).ok(); }));
            async move {
                if let Some(release) = release {
                    release.await;
                }
            }
        });
        PlansView {
            account,
            billing: Billing::Monthly,
            billing_picked: false,
            choice: None,
            changing: None,
            step: Step::Choosing,
            problem: None,
            left_open: false,
            waitlisted: None,
            focus: cx.focus_handle(),
            changing_busy: false,
            counts: Default::default(),
            count: 1,
            resubscribing: None,
            ask: None,
            settling: false,
            width: Default::default(),
            opened: None,
            work: None,
            release: None,
            poll: None,
            next_check: CHECK_EVERY,
            ticks: None,
            _subscriptions: vec![observed, quits],
        }
    }

    /// Opened again: for a new purchase, or to change `subscription`'s plan. Nothing picked.
    pub fn open_for(&mut self, changing: Option<String>, cx: &mut Context<Self>) {
        if self.changing != changing {
            self.choice = None;
            self.problem = None;
        }
        self.changing = changing;
        self.billing_picked = false;
        self.follow_billing(cx);
        self.account.update(cx, |account, cx| account.refresh(cx));
        cx.notify();
    }

    /// Changing a plan, the switch says how it's billed, also once that's only read or turns out to be
    /// different, until someone picks.
    fn follow_billing(&mut self, cx: &App) {
        if self.billing_picked {
            return;
        }
        if let Some(subscription) = self.changing.as_deref().and_then(|id| self.account.read(cx).subscription(id)) {
            self.billing = subscription.billing;
        }
    }

    pub fn pick(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        self.choice = choice;
        cx.notify();
    }

    /// Resubscribe: the ended sandbox `id` brought back on its own `plan` and `billing`, with its
    /// machine and data; paying for it as for a new one (signing in first).
    pub fn resubscribe(&mut self, id: String, plan: String, billing: Billing, cx: &mut Context<Self>) {
        self.changing = None;
        self.billing = billing;
        self.count = 1;
        self.choice = Some(Choice::Plan(plan));
        self.resubscribing = Some(id);
        self.go_on(cx);
    }

    pub fn set_billing(&mut self, billing: Billing, cx: &mut Context<Self>) {
        self.billing = billing;
        self.billing_picked = true;
        cx.notify();
    }

    /// Whether a sheet is open over the page (sign-in or the wait), by its name.
    pub fn sheet(&self) -> Option<&'static str> {
        match self.step {
            Step::Choosing => None,
            Step::SignIn(_) => Some("sign-in"),
            Step::Opening | Step::Paying { .. } | Step::Unconfirmed(_) | Step::Arriving { .. } => Some("paying"),
        }
    }

    /// Whether a sandbox just paid for is awaited here, for its page to open.
    pub fn arriving(&self) -> bool {
        matches!(self.step, Step::Arriving { .. })
    }

    /// It's among your computers now, or nobody waits for it here any more: Plans as it was.
    pub fn arrived(&mut self, cx: &mut Context<Self>) {
        if !self.arriving() {
            return;
        }
        self.step = Step::Choosing;
        self.choice = None;
        self.resubscribing = None;
        cx.notify();
    }

    fn client(&self, cx: &App) -> (kuvo_box::BoxClient, bool) {
        let account = self.account.read(cx);
        (account.client().clone(), account.live())
    }

    /// Runs `work` against the box (off this thread in the app), then `then` with its answer.
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&kuvo_box::BoxClient) -> kuvo_box::Result<T> + Send + 'static, then: impl FnOnce(&mut Self, kuvo_box::Result<T>, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let (client, live) = self.client(cx);
        let started = crate::live::run(self, live, cx, move || work(&client), then);
        started.keep(&mut self.work);
    }

    /// Continue to Payment: signed in, to checkout; else signing in first.
    pub fn go_on(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.choice.clone() else { return };
        // (Nothing new is bought while it isn't on sale, whatever was picked before. A sandbox
        // brought back isn't a new one: the box offered Resubscribe only where it can come back,
        // and the service says no itself where that's changed since.)
        let sold = match choice {
            Choice::Licence => self.account.read(cx).licence_on_sale(),
            // (A plan changed: a smaller one can be picked whatever is on sale, and the service
            // refuses a bigger one it can't give before it charges.)
            Choice::Plan(_) => self.resubscribing.is_some() || self.changing.is_some() || self.on_sale(cx),
        };
        if !sold {
            return;
        }
        self.problem = None;
        if let Some(subscription) = self.changing.clone() {
            let Choice::Plan(plan) = choice else { return };
            let billing = self.billing;
            // (Nothing's changed while it isn't known what that's for.)
            let sandboxes: Vec<String> = self.account.read(cx).subscription(&subscription).into_iter().flat_map(|subscription| subscription.renewing()).map(|sandbox| sandbox.id.clone()).collect();
            if sandboxes.is_empty() {
                return;
            }
            self.changing_busy = true;
            cx.notify();
            return self.run(move |client| client.change_subscription(&subscription, Some(&plan), billing, &sandboxes), |this, done, cx| {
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

    /// Whether sandboxes are.
    fn on_sale(&self, cx: &App) -> bool {
        self.account.read(cx).on_sale()
    }

    fn sign_in_first(&mut self, after: After, cx: &mut Context<Self>) {
        let description = match after {
            After::Waitlist(_) if !self.on_sale(cx) => "Your email, to tell you when it’s on sale.",
            After::Waitlist(_) => "Your email, to tell you when it’s back.",
            After::Buy => "We’ll email you a code. No password, and the same code makes your account if you’re new.",
        };
        let order = matches!(after, After::Buy).then(|| self.order(cx)).flatten();
        self.step = Step::SignIn(Sheet::open(self.account.clone(), "Sign in to continue", description, order, cx, move |this, outcome, cx| {
            this.step = Step::Choosing;
            if matches!(outcome, Outcome::Verified) {
                match &after {
                    After::Buy => this.checkout(cx),
                    After::Waitlist(plan) => this.join_waitlist(plan.clone(), cx),
                }
            }
            cx.notify();
        }));
        cx.notify();
    }

    /// What's being bought, as both of paying's dialogs say it: the plan or the licence picked,
    /// its price for the billing picked, and what comes with it.
    fn order(&self, cx: &App) -> Option<super::checkout::Order> {
        let account = self.account.read(cx);
        let Reading::Ready(availability) = &account.availability else { return None };
        match self.choice.as_ref()? {
            Choice::Plan(id) => {
                let plan = availability.plan(id)?;
                let shown = plan.shown.as_ref()?;
                let licence = plan.includes_licence.then(|| if account.own_licence().is_some() { "Work licence included, so yours stops renewing" } else { "Work licence included" }.to_owned());
                let line = [shown.size.clone(), licence].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let what = if self.count > 1 { format!("{} × {} sandbox", self.count, plan.price.name) } else { format!("{} sandbox", plan.price.name) };
                Some(super::checkout::Order { what: what.into(), price: shown.billed(self.billing).total(self.count)?.to_owned().into(), line: (!line.is_empty()).then(|| line.into()) })
            }
            Choice::Licence => {
                let shown = availability.licence_shown.as_ref()?;
                Some(super::checkout::Order { what: shown.name.clone().into(), price: shown.price(self.billing).to_owned().into(), line: None })
            }
        }
    }

    fn checkout(&mut self, cx: &mut Context<Self>) {
        let Some(choice) = self.choice.clone() else { return };
        let billing = self.billing;
        let count = self.count;
        let resubscribing = self.resubscribing.clone();
        self.step = Step::Opening;
        self.left_open = false;
        if matches!(choice, Choice::Plan(_)) {
            cx.emit(PlansEvent::Buying);
        }
        cx.notify();
        self.run(move |client| match &choice {
            Choice::Plan(plan) => client.hold(plan, billing, count, resubscribing.as_deref()),
            Choice::Licence => client.licence_checkout(billing),
        }, |this, done, cx| {
            match done {
                // Paid already (a grant): no checkout to open, only the sandbox to wait for.
                Ok(checkout) if checkout.paid => this.finish_paid(true, cx),
                Ok(checkout) => {
                    this.open(&checkout.url, cx);
                    let kept = checkout.reservation.map(|reservation| Kept::read(reservation, None, cx.background_executor().now()));
                    this.step = Step::Paying { checkout, state: CheckoutState::Pending, kept, unheard: false, feedback: None };
                    this.watch(cx);
                    this.tick(cx);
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
        self.next_check = CHECK_EVERY;
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(wait) = this.update(cx, |this, _| this.next_check) else { break };
                cx.background_executor().timer(wait).await;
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

    /// Counts the reservation down. At its end the checkout is read at once: whether there's room.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticks = Some(cx.spawn(async move |this, cx| {
            loop {
                let now = cx.background_executor().now();
                let next = this.update(cx, |this, cx| {
                    let Step::Paying { state: CheckoutState::Pending, kept: Some(kept @ Kept::Until(_)), .. } = &mut this.step else { return None };
                    let left = kept.left(now);
                    if left.is_none() {
                        *kept = Kept::Ended { room: None };
                        this.check_now(cx);
                    }
                    cx.notify();
                    left
                });
                let Ok(Some(left)) = next else { break };
                // (To where the next second begins.)
                let part = left.subsec_nanos();
                cx.background_executor().timer(std::time::Duration::from_nanos(if part == 0 { 1_000_000_000 } else { part.into() })).await;
            }
        }));
    }

    /// Reads how the checkout stands now (the app's return from the browser, tests).
    pub fn check_now(&mut self, cx: &mut Context<Self>) {
        let Step::Paying { checkout, state: CheckoutState::Pending, .. } = &self.step else { return };
        let id = checkout.id.clone();
        self.run(move |client| client.checkout_state(&id), |this, state, cx| this.take_state(state, cx), cx);
    }

    fn take_state(&mut self, read: kuvo_box::Result<CheckoutRead>, cx: &mut Context<Self>) {
        let Step::Paying { checkout, state, kept, unheard, feedback } = &mut self.step else { return };
        if *state != CheckoutState::Pending { return; }
        self.next_check = next_check(&read);
        let now = match read {
            // (Refused for good. A service that can't be reached now, or was asked too often, is
            // asked again.)
            Err(kuvo_box::Error::Refused(refusal)) if refusal.status < 500 && refusal.status != TOO_OFTEN => {
                let message = match refusal.reason.as_deref() {
                    Some("signed_out") => "You’re signed out. Sign in to check your plan.".to_owned(),
                    _ => refusal.message.clone(),
                };
                self.poll = None;
                self.step = Step::Unconfirmed(message);
                return cx.notify();
            }
            // A missed check, or still waiting. Keep the same browser link and any reopen feedback.
            Err(_) => {
                *unheard = true;
                return cx.notify();
            }
            Ok(CheckoutRead { state: CheckoutState::Pending, reservation, .. }) => {
                *unheard = false;
                let was = *kept;
                *kept = reservation.map(|reservation| Kept::read(reservation, was, cx.background_executor().now()));
                return cx.notify();
            }
            Ok(CheckoutRead { state: now, ask_heard, .. }) => {
                self.ask = ask_heard.then(|| checkout.id.clone());
                now
            }
        };
        self.poll = None;
        *state = now;
        *feedback = (now == CheckoutState::Paid).then(|| Self::feedback(cx));
        cx.notify();
    }

    /// A short acknowledgement, owned by this checkout. Closing or replacing it drops its timer.
    fn feedback(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
            this.update(cx, |this, cx| match &mut this.step {
                Step::Paying { state: CheckoutState::Paid, .. } => this.finish_paid(false, cx),
                Step::Paying { feedback, .. } => {
                    *feedback = None;
                    cx.notify();
                }
                _ => {}
            }).ok();
        })
    }

    fn finish_paid(&mut self, granted: bool, cx: &mut Context<Self>) {
        if matches!(self.choice, Some(Choice::Plan(_))) {
            let wait = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ARRIVES_WITHIN).await;
                this.update(cx, |this, cx| {
                    if let Step::Arriving { late, .. } = &mut this.step {
                        *late = true;
                        cx.notify();
                    }
                }).ok();
            });
            self.step = Step::Arriving { late: false, granted, _wait: wait };
            self.account.update(cx, |account, cx| account.refresh(cx));
            cx.emit(PlansEvent::Paid);
        } else {
            self.settling = true;
            self.account.update(cx, |account, cx| account.refresh(cx));
            self.settle(cx);
        }
        cx.notify();
    }

    /// The licence was paid for and the account has answered since: Plans as it was.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if !self.settling || self.account.read(cx).asking {
            return;
        }
        self.settling = false;
        self.step = Step::Choosing;
        self.choice = None;
        self.resubscribing = None;
        cx.emit(PlansEvent::Licensed);
        cx.notify();
    }

    /// The checkout just paid, to ask about once (none: nothing's asked).
    pub(crate) fn take_ask(&mut self) -> Option<String> {
        self.ask.take()
    }

    /// The checkout that's still to be paid, if one is under way.
    fn unpaid(&self) -> Option<String> {
        let Step::Paying { checkout, state: CheckoutState::Pending, .. } = &self.step else { return None };
        Some(checkout.id.clone())
    }

    /// Cancel: a checkout under way is let go (nothing was paid), and the sheet closes.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        // (What was asked meanwhile is let go: a sign-in or checkout still on its way opens nothing.)
        self.work = None;
        if let Some(id) = self.unpaid() {
            self.left_open = true;
            let (client, live) = self.client(cx);
            if live {
                self.release = Some(cx.background_executor().spawn(async move { client.release_checkout(&id).ok(); }));
            } else {
                client.release_checkout(&id).ok();
            }
        }
        self.arrived(cx);
        self.settling = false;
        self.step = Step::Choosing;
        self.poll = None;
        self.ticks = None;
        cx.notify();
    }

    /// Sold out while paying: this checkout is let go, and the account hears when there's room.
    fn wait_for_room(&mut self, cx: &mut Context<Self>) {
        let Some(Choice::Plan(plan)) = self.choice.clone() else { return };
        self.close(cx);
        self.account.update(cx, |account, cx| account.refresh(cx));
        self.join_waitlist(plan, cx);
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
                Ok(()) => this.waitlisted = Some(joined),
                Err(error) => this.problem = Some(said(&error)),
            }
            cx.notify();
        }, cx);
    }

    /// The sheet over the page: signing in, or the handoff to browser checkout.
    fn sheet_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use super::checkout::{handoff, privacy, unheard_line};
        use CheckoutState::*;

        let c = &cx.theme().colors;
        let wait = || spinner("plans-paying-spinner", IconSize::Medium, c.accent_text);
        let close = |label: &'static str| Button::new("plans-paying-cancel", label).ghost().on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        let retry = |modal: kuvo_ui::Modal, label: &'static str| modal
            .button(close("Close"))
            .button(Button::new("plans-paying-again", label).primary().on_click(cx.listener(|this, _, _, cx| this.checkout(cx))));
        let icon = |name| Icon::new(name).size(IconSize::Medium).color(c.icon);
        let card = match &self.step {
            Step::Choosing => return None,
            Step::SignIn(sheet) => return Some(sheet.view.clone().into_any_element()),
            Step::Opening => handoff("Opening checkout…", "It opens in your browser.", wait(), self.order(cx), cx),
            Step::Unconfirmed(reason) => handoff("Kuvo can’t confirm payment", reason.clone(), StatusMark::failed(), self.order(cx), cx)
                .button(close("Close")),
            Step::Paying { state: Pending, kept: Some(kept), unheard, .. } if kept.sold_out() => {
                let (title, line) = if self.count > 1 {
                    ("Someone else took the room", "If you’ve paid, your sandboxes are on their way. If not, you weren’t charged.")
                } else {
                    ("Someone else took the last spot", "If you’ve paid, your sandbox is on its way. If not, you weren’t charged.")
                };
                handoff(title, line, wait(), self.order(cx), cx)
                    .children(unheard.then(|| unheard_line(cx)))
                    .child(privacy(cx))
                    .button(close("Cancel"))
                    .button(Button::new("plans-paying-tell", "Tell Me When It’s Back").primary().on_click(cx.listener(|this, _, _, cx| this.wait_for_room(cx))))
            }
            Step::Paying { state: Pending, kept, unheard, feedback, .. } => {
                let title = if feedback.is_some() { "Reopening checkout…" } else { "Finish checkout in your browser" };
                let line = match self.choice {
                    Some(Choice::Licence) => "After you pay, Kuvo will activate your work licence automatically.",
                    _ if self.count > 1 => "After you pay, Kuvo will add your sandboxes automatically.",
                    _ => "After you pay, Kuvo will add your sandbox automatically.",
                };
                let several = self.count > 1;
                let now = cx.background_executor().now();
                handoff(title, line, wait(), self.order(cx), cx)
                    .when_some(*kept, |modal, kept| modal.child(reservation::row(kept, now, several, cx)).child(kuvo_ui::Divider::horizontal()))
                    .children(unheard.then(|| unheard_line(cx)))
                    .child(privacy(cx))
                    .button(close("Cancel"))
                    .button(Button::new("plans-paying-again", "Reopen Checkout").outlined().away()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Step::Paying { checkout, state: Pending, feedback, .. } = &mut this.step else { return };
                            let url = checkout.url.clone();
                            *feedback = Some(Self::feedback(cx));
                            this.open(&url, cx);
                            cx.notify();
                        })))
            }
            Step::Paying { state: Paid, .. } if matches!(self.choice, Some(Choice::Licence)) => {
                let check = div().debug_selector(|| "checkout-confirmed".into()).child(StatusMark::done());
                handoff("Payment received", "Updating your work licence…", check, self.order(cx), cx).child(privacy(cx))
            }
            // (Paid, and the wait after it: one picture, till the sandbox's page.)
            Step::Paying { state: Paid, .. } | Step::Arriving { .. } => {
                let late = matches!(self.step, Step::Arriving { late: true, .. });
                let several = self.count > 1;
                let line = match (late, several) {
                    (false, false) => "Its page opens as soon as your sandbox is added.",
                    (false, true) => "The first one’s page opens as soon as your sandboxes are added.",
                    (true, _) => "This takes longer than usual. You don’t have to wait.",
                };
                let adding = match (self.resubscribing.is_some(), several) {
                    (true, _) => "Bringing your sandbox back…",
                    (_, true) => "Adding your sandboxes…",
                    _ => "Adding your sandbox…",
                };
                let check = div().debug_selector(|| "checkout-confirmed".into()).child(StatusMark::done());
                let granted = matches!(self.step, Step::Arriving { granted: true, .. });
                let title = if granted { "No payment needed" } else { "Payment received" };
                handoff(title, line, check, self.order(cx), cx)
                    // (One row whether or not it can be closed yet: the sheet stays as it is.)
                    .child(
                        div().debug_selector(|| "plans-arriving".into()).flex().items_center().h(scaled(kuvo_ui::ButtonSize::Medium.height())).gap(space::S2)
                            .child(spinner("plans-arriving-spinner", IconSize::XSmall, c.text_muted))
                            .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(adding))
                            .children(late.then(|| close("Close"))),
                    )
            }
            Step::Paying { state: Declined, .. } => retry(
                handoff("Card declined", "You weren’t charged. Try a different card.", StatusMark::failed(), self.order(cx), cx), "Try Again"),
            Step::Paying { state: Cancelled, .. } => retry(
                handoff("Checkout cancelled", "If you already paid, it still counts. If not, close its page in your browser.", icon(IconName::Close), self.order(cx), cx), "Start Again"),
            Step::Paying { state: Expired, .. } => retry(
                handoff("Checkout expired", "If you already paid, it still counts. If not, close its page in your browser and start again.", icon(IconName::Clock), self.order(cx), cx), "Start Again"),
        };
        Some(crate::overlay::sheet(
            "plans-sheet",
            card.track_focus(&self.focus),
            crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                if !matches!(this.step, Step::Opening | Step::Paying { state: Paid, .. } | Step::Arriving { late: false, .. }) {
                    this.close(cx);
                }
            }),
            cx,
        ))
    }
}

impl Render for PlansView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let body: AnyElement = if !account.supported {
            kuvo_ui::Empty::new("plans-unsupported", "Plans Aren’t Here Yet").then("They come with the next Kuvo update on your main computer.").quiet().into_any_element()
        } else {
            match account.availability.clone() {
                Reading::NotYet => div().size_full().flex().flex_col().child(kuvo_ui::LoadingLabel::new("plans-loading", "Loading plans…").fill()).into_any_element(),
                Reading::Failed(why) => kuvo_ui::CouldntLoad::new("plans-failed", "Couldn’t Read the Plans").then(why).quiet().into_any_element(),
                Reading::Ready(_) if self.changing.is_some() && self.changed_with(cx).is_empty() => self.unknown_plan(cx),
                Reading::Ready(availability) => {
                    let page = if self.changing.is_some() { self.change_page(&availability, cx) } else { self.storefront(&availability, cx) };
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(div().id("plans-scroll").w_full().flex_shrink(1.).min_h_0().overflow_y_scroll().child(div().w_full().flex().justify_center().px(space::S8).pb(space::S8).child(div().w_full().max_w(px(1000.)).child(page))))
                        .into_any_element()
                }
            }
        };
        div().id("plans-page").debug_selector(|| "plans-page".into()).relative().size_full().bg(c.sidebar).child(body).children(self.sheet_view(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_is_read_again_when_the_service_asks() {
        let refused = |status: u16, body: &str| next_check(&Err(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(status, body.as_bytes())))).as_secs();
        assert_eq!(refused(429, r#"{"reason":"rate_limited","retryAfterSeconds":40}"#), 40);
        assert_eq!(refused(429, r#"{"reason":"rate_limited"}"#), 60, "it doesn't say: a minute");
        assert_eq!((refused(429, r#"{"retryAfterSeconds":0}"#), refused(429, r#"{"retryAfterSeconds":86400}"#)), (3, 300));
        assert_eq!(refused(503, "{}"), 3);
        assert_eq!(next_check(&Ok(CheckoutRead::default())), CHECK_EVERY);
    }
}
