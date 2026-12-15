//! Plans: for a new purchase the sizes, each with its own count and buy button, and the licence on
//! its own (`storefront`); signing in only then, with a code sent by email; and the wait while
//! checkout is open in the browser. Opened for one sandbox, it changes that sandbox's plan instead
//! (`spotlight`). Plans, prices, sizes, their words, how many more can be rented, the licence and
//! every refusal are the box's.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription,
    Task, Window, div, px,
};
use kuvo_box::accounts::said;
use kuvo_box::plans::{Billing, Checkout, CheckoutState};
use kuvo_ui::{
    ActiveTheme, IconName, IconSize, StyledType, TypeSize,
    button::Button,
    small::spinner,
    theme::space,
};

use super::{Account, sign_in::{Outcome, Sheet}};
use crate::areas::Reading;

mod storefront;
#[cfg(feature = "stand-in")]
pub use storefront::Direction;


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
    #[cfg(feature = "stand-in")]
    pub direction: Option<Direction>,
    billing: Billing,
    choice: Option<Choice>,
    /// A sandbox's subscription whose plan this changes (none: a new purchase).
    changing: Option<String>,
    step: Step,
    /// What the box refused on the page itself, in its words.
    problem: Option<String>,
    /// The plans you'll be told about when they're back.
    waitlisted: Vec<String>,
    focus: FocusHandle,
    /// A sandbox's plan change under way.
    changing_busy: bool,
    /// How many of each size its stepper says, by plan.
    counts: std::collections::HashMap<String, u32>,
    /// How many of the size picked are being bought.
    count: u32,
    /// The ended sandbox being brought back (Resubscribe), instead of a new one.
    resubscribing: Option<String>,
    /// The store's width as last drawn: narrower than three sizes across, they stack.
    width: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    /// This computer, as the preview shows it asleep beside a sandbox: its name and icon, and
    /// whether it's a Mac.
    here: String,
    here_icon: IconName,
    here_mac: bool,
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
        let observed = cx.observe(&account, |_, _, cx| cx.notify());
        PlansView {
            account,
            #[cfg(feature = "stand-in")]
            direction: match std::env::var("KUVO_PLANS_DRAFT").as_deref() {
                Ok("a") => Some(Direction::Compare),
                Ok("b") => Some(Direction::Split),
                Ok("c") => Some(Direction::Expand),
                _ => None,
            },
            billing: Billing::Monthly,
            choice: None,
            changing: None,
            step: Step::Choosing,
            problem: None,
            waitlisted: Vec::new(),
            focus: cx.focus_handle(),
            changing_busy: false,
            counts: Default::default(),
            count: 1,
            resubscribing: None,
            width: Default::default(),
            here: "This computer".into(),
            here_icon: IconName::Computer,
            here_mac: cfg!(target_os = "macos"),
            opened: None,
            work: None,
            release: None,
            poll: None,
            _subscriptions: vec![observed],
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

    /// This computer as the preview shows it: its name, its icon, and whether it's a Mac.
    pub fn set_here(&mut self, name: String, icon: IconName, mac: bool, cx: &mut Context<Self>) {
        if !name.is_empty() {
            self.here = name;
        }
        self.here_icon = icon;
        self.here_mac = mac;
        cx.notify();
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
        cx.notify();
    }

    /// Whether a sheet is open over the page (sign-in or the wait), by its name.
    pub fn sheet(&self) -> Option<&'static str> {
        match self.step {
            Step::Choosing => None,
            Step::SignIn(_) => Some("sign-in"),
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
                let licence = plan.includes_licence.then_some("work licence included".to_owned());
                let line = [shown.size.clone(), licence].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let what = if self.count > 1 { format!("{} × {}", self.count, plan.price.name) } else { plan.price.name.clone() };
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
        cx.notify();
        self.run(move |client| match &choice {
            Choice::Plan(plan) => client.hold(plan, billing, count, resubscribing.as_deref()),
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
            self.resubscribing = None;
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

    /// The sheet over the page: signing in, or the wait while checkout is open.
    fn sheet_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let frame = |id: &'static str, _cx: &App| kuvo_ui::Modal::new(id).occlude().w(px(420.));
        let title = |words: &str| div().text_ui(TypeSize::Body).medium().text_color(c.text).child(words.to_owned());
        let words = |words: String| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words);
        let card = match &self.step {
            Step::Choosing => return None,
            Step::SignIn(sheet) => return Some(sheet.view.clone().into_any_element()),
            Step::Opening => frame("plans-paying", cx).child(title("Opening checkout…")).child(words("It opens in your browser.".into())),
            Step::Paying { checkout, state, problem } => {
                let url = checkout.url.clone();
                let pending = *state == CheckoutState::Pending;
                let (head, line, again) = match state {
                    CheckoutState::Pending => ("Finish paying in your browser", "Checkout is open in your browser, and nothing is charged until you pay there. This moves on by itself once you have.".to_owned(), "Open Checkout Again"),
                    CheckoutState::Declined => ("Your card was declined", "Nothing was charged. You can try again with another card.".to_owned(), "Try Again"),
                    CheckoutState::Cancelled => ("Checkout was cancelled", "Nothing was charged.".to_owned(), "Start Again"),
                    CheckoutState::Expired => ("Checkout timed out", "Nothing was charged. Start again when you’re ready.".to_owned(), "Start Again"),
                    CheckoutState::Paid => return None,
                };
                let order = self.order(cx).map(|order| super::checkout::order(&order, cx));
                let again = Button::new("plans-paying-again", again).on_click(cx.listener(move |this, _, _, cx| {
                    if pending { this.open(&url, cx) } else { this.checkout(cx) }
                }));
                let again = if pending { again.outlined().away() } else { again.primary() };
                let modal = kuvo_ui::Modal::new("plans-paying").occlude().width(kuvo_ui::ModalWidth::Medium);
                let modal = if pending { modal.head(spinner("plans-paying-spinner", IconSize::Medium, c.accent_text)) } else { modal };
                modal
                    .title(head)
                    .title_selector(format!("plans-paying-{head}"))
                    .description(line)
                    .children(order)
                    .children(problem.clone().map(|problem| kuvo_ui::Notice::said("plans-paying-problem", kuvo_ui::Tone::Error, problem)))
                    .button(div().debug_selector(|| "plans-paying-cancel".into()).child(Button::new("plans-paying-cancel", if pending { "Cancel" } else { "Close" }).ghost().on_click(cx.listener(|this, _, _, cx| this.close(cx)))))
                    .button(div().debug_selector(|| "plans-paying-again".into()).child(again))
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

