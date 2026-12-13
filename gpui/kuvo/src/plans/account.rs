//! Settings › Account (#5112): who the setup is signed in as, each rented sandbox with its plan, price
//! and renewal, the work licence (included, bought on its own, or not yet), and invoices through
//! Creem's portal in the browser. Signing in here ends on this page.

use gpui::{AnyElement, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px};
use kuvo_box::accounts::said;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, ListHeader, ListRow, Notice, StyledType, Tone, TypeSize,
    button::{Button, ButtonSize},
    theme::{radius, space},
};

use super::{Account, Held, long_day, per, sign_in::Sheet};

pub enum AccountEvent {
    /// Computers › Plans.
    SeePlans,
    /// A sandbox's page under Computers, by its computer's key (`sandbox:<id>` before it joins).
    Show(String),
}

/// A question before something that can't be taken back.
struct Asking {
    title: String,
    words: String,
    go: String,
    subscription: String,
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
        if !live {
            let done = work(&client);
            return finish(self, done, cx);
        }
        self.busy = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work(&client) }).await;
            this.update(cx, |this, cx| finish(this, done, cx)).ok();
        }));
        cx.notify();
    }

    fn sign_in(&mut self, title: &'static str, cx: &mut Context<Self>) {
        self.problem = None;
        self.sign_in = Some(Sheet::open(
            self.account.clone(),
            title,
            "We’ll email you a code. When you enter it, we’ll sign you in or create an account if you’re new.",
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

    fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(asking) = self.asking.take() else { return };
        let id = asking.subscription;
        self.run(move |client| client.cancel_subscription(&id), |_, _, _| {}, cx);
    }

    /// A row of a card of its own (`first`, `last`: where it stands in its card).
    fn row(key: impl Into<String>, title: impl Into<SharedString>, line: impl Into<SharedString>, first: bool, last: bool) -> ListRow {
        let key = key.into();
        ListRow::new(SharedString::from(key.clone()), title).selector(key).description(line).in_card(first, last)
    }

    fn group(key: &'static str, label: &'static str) -> ListHeader {
        ListHeader::new(key, label)
    }

    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let busy = self.busy.is_some();
        let email = account.email().map(str::to_owned);
        let title = if email.is_some() { "Signed In As" } else { "Sign In or Sign Up" };
        let page = div()
            .pt(space::S8)
            .flex()
            .flex_col()
            .child(Self::group("account-heading", title).selector(format!("account-heading-{title}")));
        let Some(email) = email else {
            let actions = div().flex().items_center().gap(space::S2)
                .child(Button::new("account-sign-up", "Sign Up").size(ButtonSize::Row).outlined()
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in("Sign up for Kuvo", cx))))
                .child(Button::new("account-sign-in", "Sign In").size(ButtonSize::Row).outlined()
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in("Sign in to Kuvo", cx))))
                .child(Button::new("account-see-plans", "See Plans").size(ButtonSize::Row).outlined().away()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))));
            let row = Self::row("account-signed-out", "Not signed in", "Kuvo is free for personal use. No plan required.", true, true)
                .end_slot(actions);
            return page.child(row).into_any_element();
        };
        let who = Self::row("account-who", email, "Signed in on all your computers", true, true)
            .end_slot(Button::new("account-sign-out", "Sign Out").size(ButtonSize::Row).outlined().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))));
        // Each sandbox: its plan, price, and its renewal or how it stands.
        let sandboxes: Vec<(String, String, String, Option<String>)> = account
            .sandboxes()
            .into_iter()
            .map(|(subscription, sandbox)| {
                let name = sandbox.name.clone().unwrap_or_else(|| "Sandbox".into());
                let mut parts = vec![account.plan_name(&sandbox.plan)];
                // (A granted plan has no price or renewal: its box's grant line says so.)
                if let Some(grant) = &sandbox.grant {
                    let line = grant.title.clone();
                    let key = sandbox.computer_key.clone().unwrap_or_else(|| format!("sandbox:{}", sandbox.id));
                    return (sandbox.id.clone(), name, line, Some(key));
                }
                parts.extend(account.plan_price(&sandbox.plan, sandbox.billing));
                parts.push(match sandbox.state.as_str() {
                    "starting" => "getting ready".into(),
                    "failed" => "couldn’t be made".into(),
                    "renewal_failed" => "its renewal didn’t go through".into(),
                    "paused" => "paused".into(),
                    _ => subscription.period_end.as_deref().and_then(long_day).map_or_else(String::new, |day| format!("renews {day}")),
                });
                let key = sandbox.computer_key.clone().unwrap_or_else(|| format!("sandbox:{}", sandbox.id));
                (sandbox.id.clone(), name, parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "), Some(key))
            })
            .collect();
        let count = sandboxes.len();
        let sandbox_rows: Vec<AnyElement> = if sandboxes.is_empty() {
            vec![Self::row("account-no-sandboxes", "No sandboxes", "Rent one to keep agents working while your computers sleep.", true, true)
                .end_slot(Button::new("account-sandboxes-plans", "See Plans").size(ButtonSize::Row).outlined().away().on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))))
                .into_any_element()]
        } else {
            sandboxes
                .into_iter()
                .enumerate()
                .map(|(ix, (id, name, line, key))| {
                    Self::row(format!("account-sandbox-{id}"), name, line, ix == 0, ix + 1 == count)
                        .start_slot(div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(IconName::Cloud).color(c.icon)))
                        .opens(cx.listener(move |_, _, _, cx| {
                            if let Some(key) = key.clone() {
                                cx.emit(AccountEvent::Show(key));
                            }
                        }))
                        .into_any_element()
                })
                .collect()
        };
        // The work licence: included with a plan, bought on its own, or not yet.
        let licence = match account.licence_now() {
            Held::Included(id) => {
                let named = account.subscription(&id).and_then(|subscription| subscription.sandbox.as_ref()).map(|sandbox| (sandbox.name.clone().unwrap_or_else(|| "a sandbox".into()), account.plan_name(&sandbox.plan)));
                let line = match named {
                    Some((name, plan)) => format!("Included with {name}’s {plan} plan. It covers you on all your computers."),
                    None => "Included with your plan. It covers you on all your computers.".into(),
                };
                Self::row("account-licence", "Active", line, true, true).into_any_element()
            }
            Held::Own(id) => {
                let subscription = id.as_deref().and_then(|id| account.subscription(id)).cloned();
                let mut parts = Vec::new();
                if let Some(subscription) = &subscription {
                    if let crate::areas::Reading::Ready(availability) = &account.availability {
                        parts.push(format!("{} {}", super::money(availability.licence.cents(subscription.billing), &availability.licence.currency), per(subscription.billing)));
                    }
                    parts.extend(subscription.period_end.as_deref().and_then(long_day).map(|day| format!("renews {day}")));
                }
                parts.push("covers you on all your computers".into());
                let cancel = subscription.map(|subscription| {
                    let ends = subscription.period_end.as_deref().and_then(long_day);
                    Button::new("account-licence-cancel", "Cancel…").size(ButtonSize::Row).removal().disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                        this.asking = Some(Asking {
                            title: "Cancel your work licence?".into(),
                            words: match &ends {
                                Some(day) => format!("It stays active until {day}, and isn’t renewed."),
                                None => "It stays active until the end of what you paid for, and isn’t renewed.".into(),
                            },
                            go: "Cancel Licence".into(),
                            subscription: subscription.id.clone(),
                        });
                        cx.notify();
                    }))
                });
                let row = Self::row("account-licence", "Active", parts.join(" · "), true, true);
                match cancel {
                    Some(cancel) => row.end_slot(cancel),
                    None => row,
                }
                .into_any_element()
            }
            Held::None => Self::row("account-licence", "Not active", "Kuvo is free for personal use. For your job or for clients, you need a work licence.", true, true)
                .end_slot(Button::new("account-licence-plans", "See Plans").size(ButtonSize::Row).outlined().away().on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))))
                .into_any_element(),
        };
        let billing = Self::row("account-billing", "Invoices and payment method", "Kept by Creem, who takes the payments.", true, true)
            .end_slot(Button::new("account-billing-open", "Open in Browser").size(ButtonSize::Row).outlined().away().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.billing(cx))));
        let add = (count > 0).then(|| Button::new("account-add-sandbox", "Add a Sandbox").size(ButtonSize::Row).outlined().away().on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))));
        let problem = self.problem.clone().map(|problem| div().pt(space::S3).child(Notice::said("account-problem", Tone::Error, problem)));
        let sandboxes = Self::group("account-sandboxes", "Sandboxes");
        let sandboxes = match add {
            Some(add) => sandboxes.end_slot(add),
            None => sandboxes,
        };
        page.child(who)
            .children(problem)
            .child(sandboxes)
            .children(sandbox_rows)
            .child(Self::group("account-licence-group", "Work Licence"))
            .child(licence)
            .child(Self::group("account-billing-group", "Billing"))
            .child(billing)
            .into_any_element()
    }

    fn asking_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asking = self.asking.as_ref()?;
        let card = kuvo_ui::Modal::new("account-asking")
            .occlude()
            .width(kuvo_ui::ModalWidth::Small)
            .title(asking.title.clone())
            .description(asking.words.clone())
            .button(Button::new("account-asking-keep", "Keep It").ghost().on_click(cx.listener(|this, _, _, cx| {
                this.asking = None;
                cx.notify();
            })))
            .button(div().debug_selector(|| "account-asking-go".into()).child(Button::new("account-asking-go", asking.go.clone()).destructive().on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))));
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
            div().pt(space::S8).text_ui(TypeSize::Body).text_color(c.text_muted).child("Your account comes with the next Kuvo update on your main computer.").into_any_element()
        } else if let Some(offer) = &account.holder_away {
            let sign_in = Button::new("account-sign-in", offer.label.clone()).size(ButtonSize::Row).outlined()
                .on_click(cx.listener(|this, _, _, cx| this.sign_in("Sign in to Kuvo", cx)));
            div().pt(space::S8)
                .child(Self::row("account-holder-away", offer.title.clone(), offer.message.clone(), true, true).end_slot(sign_in))
                .into_any_element()
        } else if let (None, Some(problem)) = (&account.me, account.problem.clone()) {
            // Never read: why, in the box's words, and Try Again.
            div()
                .pt(space::S8)
                .child(kuvo_ui::CouldntLoad::new("account-unread", "Your account couldn’t be read").then(problem).on_retry(cx.listener(|this, _, _, cx| this.shown(cx))).in_card(true, true))
                .into_any_element()
        } else if account.me.is_none() {
            div().pt(space::S8).child(kuvo_ui::small::LoadingLabel::new("account-loading", "Loading your account…")).into_any_element()
        } else {
            self.page(cx)
        };
        div()
            .id("account-page")
            .debug_selector(|| "account-page".into())
            .relative()
            .size_full()
            .bg(c.sidebar)
            .child(div().id("account-scroll").size_full().overflow_y_scroll().child(div().w_full().flex().justify_center().px(space::S8).pb(space::S10).child(div().w_full().max_w(px(crate::settings::PAGE_WIDTH)).child(body))))
            .children(self.sign_in.as_ref().map(|sheet| sheet.view.clone()))
            .children(self.asking_view(cx))
    }
}
