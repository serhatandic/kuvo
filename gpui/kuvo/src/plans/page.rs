//! Computers › Plans (#5112; drawn as the user picked in #5586, `spotlight`): the plans and only the
//! licence to pick from, nothing picked at first, one Continue to Payment; signing in only then,
//! with a code sent by email; and the wait while checkout is open in the browser. Opened for one
//! sandbox, it changes that sandbox's plan instead. Plans, prices, sizes, their words, the licence
//! and every refusal are the box's.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription,
    Task, Window, div, px,
};
use kuvo_box::accounts::said;
use kuvo_box::plans::{Billing, Challenge, Checkout, CheckoutState};
use kuvo_ui::{
    ActiveTheme, IconName, StyledType, TypeSize,
    button::Button,
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use super::{Account, money, per};
use crate::areas::Reading;

mod spotlight;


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
    /// The plan card the pointer is on: the preview shows it.
    pointed: Option<String>,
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
            pointed: None,
            here: "This computer".into(),
            here_icon: IconName::Computer,
            here_mac: cfg!(target_os = "macos"),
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
        self.pointed = None;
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
        // (The pointer is on the sheet now, not on a card.)
        self.pointed = None;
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
                            // (The plan picked stays picked: the bar says you're on its list.)
                            this.step = Step::Choosing;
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
        self.pointed = None;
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
                    let bar = self.bar(&availability, cx);
                    let footer = self.footer(&availability, cx);
                    // The bar follows the page: right under it while there's room, at the window's
                    // foot (the page scrolling above it) when there isn't; the reassurance under it,
                    // last.
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(div().id("plans-scroll").w_full().flex_shrink(1.).min_h_0().overflow_y_scroll().child(div().w_full().flex().justify_center().px(space::S8).pb(space::S5).child(div().w_full().max_w(px(1000.)).child(page))))
                        .children(bar)
                        .children(footer)
                        .into_any_element()
                }
            }
        };
        div().id("plans-page").debug_selector(|| "plans-page".into()).relative().size_full().bg(c.sidebar).child(body).children(self.sheet_view(cx))
    }
}

fn quiet_page(selector: &'static str, words: &str, cx: &App) -> AnyElement {
    div().debug_selector(move || selector.into()).size_full().flex().items_center().justify_center().px(space::S8).text_ui(TypeSize::Body).text_color(cx.theme().colors.text_muted).child(words.to_owned()).into_any_element()
}
