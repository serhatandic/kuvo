//! Settings › Account (#5112): who the setup is signed in as, each rented sandbox with its plan, price
//! and renewal, the work licence (included, bought on its own, or not yet), and invoices through
//! Creem's portal in the browser. Signed out, it says Kuvo is free for personal use, and that you
//! sign in only when you buy. Every fact and refusal is the box's.

use gpui::{AnyElement, App, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::accounts::said;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, StyledType, TypeSize,
    button::{Button, ButtonSize},
    theme::{radius, space},
};

use super::{Account, Held, long_day, per};
use super::page::card;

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
    busy: Option<Task<()>>,
    problem: Option<String>,
    /// The address last opened (tests read it).
    pub opened: Option<String>,
    _observe: gpui::Subscription,
}

impl EventEmitter<AccountEvent> for AccountView {}

impl AccountView {
    pub fn new(account: Entity<Account>, cx: &mut Context<Self>) -> AccountView {
        let observe = cx.observe(&account, |_, _, cx| cx.notify());
        AccountView { account, asking: None, busy: None, problem: None, opened: None, _observe: observe }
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

    fn row(key: String, first: bool, last: bool, cx: &App) -> gpui::Div {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || key)
            .w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S5)
            .py(space::S4)
            .when(first, |d| d.rounded_t(radius::POPOVER))
            .when(last, |d| d.rounded_b(radius::POPOVER))
            .when(!last, |d| d.border_b_1().border_color(c.border))
    }

    fn lines(title: String, line: String, cx: &App) -> gpui::Div {
        let c = &cx.theme().colors;
        div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5).child(div().text_ui(TypeSize::Body).text_color(c.text).child(title)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
    }

    fn group(label: &str, cx: &App) -> gpui::Div {
        div().pt(space::S8).pb(space::S2).flex().items_center().text_ui(TypeSize::Body).text_color(cx.theme().colors.text_muted).child(div().flex_1().child(label.to_owned()))
    }

    fn page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let account = self.account.read(cx);
        let busy = self.busy.is_some();
        let Some(email) = account.email().map(str::to_owned) else {
            // Signed out: nothing to manage, and nothing needed for personal use.
            let row = Self::row("account-signed-out".into(), true, true, cx)
                .child(Self::lines("Not signed in".into(), "Kuvo is free for personal use. You sign in only when you rent a sandbox or get a work licence.".into(), cx))
                .child(Button::new("account-see-plans", "See Plans").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))));
            return div().pt(space::S8).child(card(cx).child(row)).into_any_element();
        };
        let who = Self::row("account-who".into(), true, true, cx)
            .child(Self::lines(email, "Signed in on all your computers".into(), cx))
            .child(div().debug_selector(|| "account-sign-out".into()).child(Button::new("account-sign-out", "Sign Out").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.sign_out(cx)))));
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
            vec![Self::row("account-no-sandboxes".into(), true, true, cx)
                .child(Self::lines("No sandboxes".into(), "Rent one to keep agents working while your computers sleep.".into(), cx))
                .child(Button::new("account-sandboxes-plans", "See Plans").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))))
                .into_any_element()]
        } else {
            sandboxes
                .into_iter()
                .enumerate()
                .map(|(ix, (id, name, line, key))| {
                    Self::row(format!("account-sandbox-{id}"), ix == 0, ix + 1 == count, cx)
                        .id(SharedString::from(format!("account-sandbox-{id}")))
                        .cursor_pointer()
                        .hover(|d| d.bg(c.hover))
                        .child(div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(IconName::Cloud).color(c.icon)))
                        .child(Self::lines(name, line, cx))
                        .child(Icon::new(IconName::ChevronRight).color(c.icon))
                        .on_click(cx.listener(move |_, _, _, cx| {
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
                Self::row("account-licence".into(), true, true, cx).child(Self::lines("Active".into(), line, cx)).into_any_element()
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
                    div().debug_selector(|| "account-licence-cancel".into()).child(Button::new("account-licence-cancel", "Cancel…").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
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
                    })))
                });
                Self::row("account-licence".into(), true, true, cx).child(Self::lines("Active".into(), parts.join(" · "), cx)).children(cancel).into_any_element()
            }
            Held::None => Self::row("account-licence".into(), true, true, cx)
                .child(Self::lines("Not active".into(), "Kuvo is free for personal use. For your job or for clients, you need a work licence.".into(), cx))
                .child(Button::new("account-licence-plans", "See Plans").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))))
                .into_any_element(),
        };
        let billing = Self::row("account-billing".into(), true, true, cx)
            .child(Self::lines("Invoices and payment method".into(), "Kept by Creem, who takes the payments.".into(), cx))
            .child(div().debug_selector(|| "account-billing-open".into()).child(Button::new("account-billing-open", "Open in Browser").icon_after(IconName::External).size(ButtonSize::Small).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.billing(cx)))));
        let add = (count > 0).then(|| Button::new("account-add-sandbox", "Add a Sandbox").size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(AccountEvent::SeePlans))));
        let problem = self.problem.clone().map(|problem| div().debug_selector(|| "account-problem".into()).pt(space::S3).text_ui(TypeSize::Small).text_color(c.danger).child(problem));
        div()
            .pt(space::S8)
            .flex()
            .flex_col()
            .child(card(cx).child(who))
            .children(problem)
            .child(Self::group("Sandboxes", cx).children(add))
            .child(card(cx).children(sandbox_rows))
            .child(Self::group("Work Licence", cx))
            .child(card(cx).child(licence))
            .child(Self::group("Billing", cx))
            .child(card(cx).child(billing))
            .into_any_element()
    }

    fn asking_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let asking = self.asking.as_ref()?;
        let card = div()
            .id("account-asking")
            .debug_selector(|| "account-asking".into())
            .occlude()
            .w(px(400.))
            .flex()
            .flex_col()
            .gap(space::S4)
            .p(space::S6)
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(asking.title.clone()))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(asking.words.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1())
                    .child(Button::new("account-asking-keep", "Keep It").ghost().on_click(cx.listener(|this, _, _, cx| {
                        this.asking = None;
                        cx.notify();
                    })))
                    .child(div().debug_selector(|| "account-asking-go".into()).child(Button::new("account-asking-go", asking.go.clone()).destructive().on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))),
            );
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
        } else if let (None, Some(problem)) = (&account.me, account.problem.clone()) {
            // Never read: why, in the box's words, and Try Again.
            div()
                .pt(space::S8)
                .child(card(cx).child(Self::row("account-unread".into(), true, true, cx)
                    .child(Self::lines("Your account couldn’t be read".into(), problem, cx))
                    .child(Button::new("account-read-again", "Try Again").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.shown(cx))))))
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
            .children(self.asking_view(cx))
    }
}
