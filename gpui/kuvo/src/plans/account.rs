//! Settings › Kuvo Account (#5112): who the setup is signed in as, and what's paid for: the work
//! licence, each rented sandbox and the invoices (Creem's portal, in the browser), each with the
//! words its box says. Signing in here ends on this page.

use gpui::{AnyElement, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px};
use kuvo_box::accounts::said;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, ListHeader, ListRow, Notice, StyledType, Tone, TypeSize,
    button::{Button, ButtonSize},
    theme::space,
};

use kuvo_box::plans::Paid;

use super::{Account, Held, sign_in::Sheet};
use crate::areas::Reading;

pub enum AccountEvent {
    /// Computers › Plans.
    SeePlans,
    /// A sandbox's page under Computers, by its computer's key (`sandbox:<id>` before it joins).
    Show(String),
}

/// What a question's button does.
enum Does {
    SignOut,
    /// Cancels this subscription.
    Cancel(String),
}

/// A question before something that can't be taken back at once.
struct Asking {
    title: String,
    words: String,
    keep: &'static str,
    go: String,
    does: Does,
}

pub struct AccountView {
    account: Entity<Account>,
    asking: Option<Asking>,
    sign_in: Option<Sheet>,
    busy: Option<Task<()>>,
    problem: Option<String>,
    /// The address last opened (tests read it).
    pub opened: Option<String>,
    _observe: gpui::Subscription,
}

impl EventEmitter<AccountEvent> for AccountView {}

impl AccountView {
    pub fn new(account: Entity<Account>, cx: &mut Context<Self>) -> AccountView {
        let observe = cx.observe(&account, |this: &mut Self, account, cx| {
            if account.read(cx).signed_in() {
                this.sign_in = None;
            }
            cx.notify();
        });
        AccountView { account, sign_in: None, asking: None, busy: None, problem: None, opened: None, _observe: observe }
    }

    /// Shown: read again.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.account.update(cx, |account, cx| account.refresh(cx));
    }

    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&kuvo_box::BoxClient) -> kuvo_box::Result<T> + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let (client, live) = {
            let account = self.account.read(cx);
            (account.client().clone(), account.live())
        };
        let finish = move |this: &mut Self, done: kuvo_box::Result<T>, cx: &mut Context<Self>| {
            this.busy = None;
            match done {
                Ok(value) => {
                    this.problem = None;
                    then(this, value, cx);
                }
                Err(error) => this.problem = Some(said(&error)),
            }
            this.account.update(cx, |account, cx| account.refresh(cx));
            cx.notify();
        };
        let started = crate::live::run(self, live, cx, move || work(&client), finish);
        started.keep(&mut self.busy);
        if live {
            cx.notify();
        }
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.sign_in = Some(Sheet::open(
            self.account.clone(),
            "Sign in to Kuvo",
            "We’ll email you a code. New here? This makes your account.",
            None,
            cx,
            |this, _, cx| {
                this.sign_in = None;
                cx.notify();
            },
        ));
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.account.read(cx).me.as_ref().and_then(|me| me.session_id.clone()) else { return };
        self.run(move |client| client.end_account_session(&session), |_, _, _| {}, cx);
    }

    fn billing(&mut self, cx: &mut Context<Self>) {
        self.run(|client| client.billing_portal(), |this, url, cx| {
            this.opened = Some(url.clone());
            if this.account.read(cx).live() {
                kuvo_ui::links::open(&url, kuvo_ui::links::Place::SignIn, cx);
            }
        }, cx);
    }

    /// What was asked about, done.
    fn go(&mut self, cx: &mut Context<Self>) {
        match self.asking.take().map(|asking| asking.does) {
            Some(Does::SignOut) => self.sign_out(cx),
            Some(Does::Cancel(id)) => self.run(move |client| client.cancel_subscription(&id), |_, _, _| {}, cx),
            None => {}
        }
        cx.notify();
    }

    /// A row of a card of its own (`first`, `last`: where it stands in its card).
    fn row(key: impl Into<String>, title: impl Into<SharedString>, line: impl Into<SharedString>, first: bool, last: bool) -> ListRow {
        let key = key.into();
        ListRow::new(SharedString::from(key.clone()), title).selector(key).description(line).in_card(first, last)
    }

    /// See Plans, while anything there can be bought.
    fn see_plans(&self, key: &'static str, style: fn(Button) -> Button, cx: &mut Context<Self>) -> Option<Button> {
        let account = self.account.read(cx);
        (account.on_sale() || account.licence_on_sale()).then(|| style(Button::new(key, "See Plans").size(ButtonSize::Row)).on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))))
    }

    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let busy = self.busy.is_some();
        let page = div().flex().flex_col();
        let Some(email) = self.account.read(cx).email().map(str::to_owned) else {
            let plans = self.see_plans("account-see-plans", Button::outlined, cx);
            let words = if self.account.read(cx).on_sale() {
                "Kuvo is free for personal use. An account is for a work licence or a rented computer."
            } else if plans.is_some() {
                "Kuvo is free for personal use. An account is for a work licence."
            } else {
                "Kuvo is free for personal use. An account holds what you pay for."
            };
            let actions = div().flex().items_center().gap(space::S2)
                .child(Button::new("account-sign-in", "Sign In…").size(ButtonSize::Row).outlined().on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))))
                .children(plans);
            return page.child(Self::row("account-signed-out", "You don’t need an account", words, true, true).end_slot(actions)).into_any_element();
        };
        let who = Self::row("account-who", email.clone(), "", true, true)
            .start_slot(div().flex().flex_none().items_center().justify_center().size(px(28.)).rounded_full().bg(c.sunken).child(Icon::new(IconName::User).size(IconSize::Nav).color(c.icon)))
            .end_slot(Button::new("account-sign-out", "Sign Out…").size(ButtonSize::Row).outlined().disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                this.asking = Some(Asking {
                    title: format!("Sign out of {email}?"),
                    words: "It signs out on all your computers. What you pay for goes on until you cancel it.".into(),
                    keep: "Stay Signed In",
                    go: "Sign Out".into(),
                    does: Does::SignOut,
                });
                cx.notify();
            })));
        let problem = self.problem.clone().map(|problem| div().pt(space::S3).child(Notice::said("account-problem", Tone::Error, problem)));
        page.child(who).children(problem).children(self.paid_for(busy, cx)).into_any_element()
    }

    /// What's paid for, or that nothing is; and nothing of the kind until it's known.
    fn paid_for(&mut self, busy: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let heading = || ListHeader::new("account-paid", "What You Pay For");
        match &account.billing {
            Reading::Ready(()) => {}
            Reading::NotYet => return vec![
                heading().into_any_element(),
                ListRow::new("account-paid-reading", "").selector("account-paid-reading").body(kuvo_ui::small::LoadingLabel::new("account-paid-loading", "Reading what you pay for…")).in_card(true, true).into_any_element(),
            ],
            Reading::Failed(why) => {
                let why = why.clone();
                return vec![
                    heading().into_any_element(),
                    kuvo_ui::CouldntLoad::new("account-paid-unread", "What you pay for couldn’t be read").then(why).on_retry(cx.listener(|this, _, _, cx| this.shown(cx))).in_card(true, true).into_any_element(),
                ];
            }
        }
        /// A thing paid for, as its row draws it.
        struct Thing {
            key: String,
            title: String,
            paid: Paid,
            opens: Option<String>,
            subscription: Option<String>,
        }
        let mut things = Vec::new();
        match account.licence_now() {
            Held::None => {
                // (One whose payment failed for good isn't active, and is still what needs doing.)
                if let Some(due) = account.subscriptions.iter().find(|each| each.kind == "licence" && each.paid.as_ref().is_some_and(|paid| paid.billing_label.is_some())) {
                    things.push(Thing { key: "account-licence".into(), title: "Work licence".into(), paid: due.paid.clone().unwrap_or_default(), opens: None, subscription: None });
                }
            }
            Held::Included(id) => {
                let with = account.subscription(&id).and_then(|subscription| subscription.rentals().next()).and_then(|sandbox| sandbox.name.clone());
                let words = with.map_or_else(|| "Included with your plan.".to_owned(), |name| format!("Included with {name}."));
                things.push(Thing { key: "account-licence".into(), title: "Work licence".into(), paid: Paid { words, ..Paid::default() }, opens: None, subscription: None });
            }
            Held::Own(id) => {
                let paid = id.as_deref().and_then(|id| account.subscription(id)).and_then(|subscription| subscription.paid.clone()).unwrap_or_default();
                things.push(Thing { key: "account-licence".into(), title: "Work licence".into(), paid, opens: None, subscription: id });
            }
        }
        things.extend(account.sandboxes().into_iter().map(|(_, sandbox)| sandbox).chain(account.ended_sandboxes()).map(|sandbox| Thing {
            key: format!("account-sandbox-{}", sandbox.id),
            title: sandbox.name.clone().unwrap_or_else(|| "Sandbox".into()),
            // (A granted plan has nothing to pay: its grant's own title.)
            paid: match sandbox.grant.as_ref().filter(|_| !sandbox.paid.as_ref().is_some_and(|paid| paid.ended)) {
                Some(grant) => Paid { words: grant.title.clone(), ..Paid::default() },
                None => sandbox.paid.clone().unwrap_or_default(),
            },
            opens: Some(sandbox.computer_key.clone().unwrap_or_else(|| format!("sandbox:{}", sandbox.id))),
            subscription: None,
        }));
        // (Whoever ever paid has invoices, also once nothing goes on.)
        let invoices = account.subscriptions.iter().any(|subscription| !subscription.granted);
        let mut drawn = Vec::new();
        if things.is_empty() {
            let row = Self::row("account-pays-nothing", "You pay nothing", "Kuvo is free for personal use. For your job or clients you need a work licence.", true, !invoices);
            let row = match self.see_plans("account-see-plans", Button::outlined, cx) {
                Some(plans) => row.end_slot(plans),
                None => row,
            };
            drawn.push(div().pt(space::S8).child(row).into_any_element());
        } else {
            let heading = heading();
            drawn.push(match self.see_plans("account-see-plans", Button::ghost, cx) {
                Some(plans) => heading.end_slot(plans),
                None => heading,
            }.into_any_element());
        }
        let count = things.len();
        for (ix, thing) in things.into_iter().enumerate() {
            let Paid { words, warning, billing_label, cancel, .. } = thing.paid;
            let row = ListRow::new(SharedString::from(thing.key.clone()), thing.title).selector(thing.key.clone()).in_card(ix == 0, ix + 1 == count && !invoices);
            let row = if warning {
                row.description_element(div().debug_selector(move || format!("{}-warning", thing.key)).text_ui(TypeSize::Small).text_color(c.warning_text).child(words))
            } else {
                row.description(words)
            };
            let row = if let Some(key) = thing.opens {
                row.opens(cx.listener(move |_, _, _, cx| cx.emit(AccountEvent::Show(key.clone()))))
            } else if let Some(label) = billing_label {
                row.end_slot(Button::new("account-fix-payment", label).size(ButtonSize::Row).primary().away().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.billing(cx))))
            } else if let (Some(cancel), Some(subscription)) = (cancel, thing.subscription) {
                row.end_slot(Button::new("account-licence-cancel", "Cancel…").size(ButtonSize::Row).outlined().disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                    this.asking = Some(Asking { title: cancel.title.clone(), words: cancel.message.clone(), keep: "Keep Licence", go: cancel.label.clone(), does: Does::Cancel(subscription.clone()) });
                    cx.notify();
                })))
            } else {
                row
            };
            drawn.push(row.into_any_element());
        }
        if invoices {
            drawn.push(Self::row("account-billing", "Invoices and payment method", "", false, true)
                .wrap_title()
                .end_slot(Button::new("account-billing-open", "Open in Browser").size(ButtonSize::Row).outlined().away().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.billing(cx))))
                .into_any_element());
        }
        drawn
    }

    fn asking_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asking = self.asking.as_ref()?;
        let card = kuvo_ui::Modal::new("account-asking", asking.title.clone())
            .occlude()
            .width(kuvo_ui::ModalWidth::Small)
            .description(asking.words.clone())
            .button(Button::new("account-asking-keep", asking.keep).ghost().on_click(cx.listener(|this, _, _, cx| {
                this.asking = None;
                cx.notify();
            })))
            .button(div().debug_selector(|| "account-asking-go".into()).child(Button::new("account-asking-go", asking.go.clone()).destructive().on_click(cx.listener(|this, _, _, cx| this.go(cx)))));
        Some(crate::overlay::sheet(
            "account-asking-sheet",
            card,
            crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.asking = None;
                cx.notify();
            }),
            cx,
        ))
    }
}

impl Render for AccountView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let body: AnyElement = if !account.supported {
            div().text_ui(TypeSize::Body).text_color(c.text_muted).child("Your account comes with the next Kuvo update on your main computer.").into_any_element()
        } else if let Some(offer) = &account.holder_away {
            let sign_in = Button::new("account-sign-in", offer.label.clone()).size(ButtonSize::Row).outlined()
                .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)));
            div()
                .child(Self::row("account-holder-away", offer.title.clone(), offer.message.clone(), true, true).end_slot(sign_in))
                .into_any_element()
        } else if let (None, Some(problem)) = (&account.me, account.problem.clone()) {
            // Never read: why, in the box's words, and Try Again.
            div()
                .child(kuvo_ui::CouldntLoad::new("account-unread", "Your account couldn’t be read").then(problem).on_retry(cx.listener(|this, _, _, cx| this.shown(cx))).in_card(true, true))
                .into_any_element()
        } else if account.me.is_none() {
            kuvo_ui::small::LoadingLabel::new("account-loading", "Loading your account…").into_any_element()
        } else {
            self.page(cx)
        };
        let title = div().debug_selector(|| "account-title".into()).pt(space::S8).pb(space::S4).text_ui(TypeSize::Title).medium().text_color(c.text).child("Kuvo Account");
        div()
            .id("account-page")
            .debug_selector(|| "account-page".into())
            .relative()
            .size_full()
            .bg(c.sidebar)
            .child(div().id("account-scroll").size_full().overflow_y_scroll().child(div().w_full().flex().justify_center().px(space::S8).pb(space::S10).child(div().w_full().max_w(px(crate::settings::PAGE_WIDTH)).child(title).child(body))))
            .children(self.sign_in.as_ref().map(|sheet| sheet.view.clone()))
            .children(self.asking_view(cx))
    }
}
