//! One email-code sheet for Settings and Plans. The caller owns what happens after verification.
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, Focusable, InteractiveElement, IntoElement, ParentElement, Render, Subscription, Window,
};
use kuvo_box::{accounts::said, plans::Challenge};
use kuvo_ui::{
    button::Button, text_field::{TextField, TextFieldEvent},
};

use super::Account;

pub(super) enum Outcome {
    Cancelled,
    Verified,
}

enum Reply {
    Sent(Challenge),
    Verified,
}

pub(super) struct Sheet {
    pub view: Entity<SignIn>,
    _finished: Subscription,
}

impl Sheet {
    pub fn open<T: 'static>(
        account: Entity<Account>,
        title: &'static str,
        description: &'static str,
        order: Option<super::checkout::Order>,
        cx: &mut Context<T>,
        finish: impl Fn(&mut T, &Outcome, &mut Context<T>) + 'static,
    ) -> Self {
        let view = cx.new(|cx| SignIn::new(account, title, description, order, cx));
        let finished = cx.subscribe(&view, move |this, _, outcome, cx| finish(this, outcome, cx));
        Self { view, _finished: finished }
    }
}

pub(super) struct SignIn {
    account: Entity<Account>,
    title: &'static str,
    description: String,
    /// What's being bought, where signing in is for that: said at the top, the same as while paying.
    order: Option<super::checkout::Order>,
    email: Entity<TextField>,
    code: Entity<TextField>,
    focus_next: Option<Entity<TextField>>,
    key: String,
    challenge: Option<Challenge>,
    busy: bool,
    problem: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Outcome> for SignIn {}

impl SignIn {
    fn new(account: Entity<Account>, title: &'static str, description: &'static str, order: Option<super::checkout::Order>, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| TextField::new(cx).placeholder("you@example.com").submits_on_enter(true));
        let code = cx.new(|cx| TextField::new(cx).placeholder("8-character code").submits_on_enter(true));
        let subscriptions = [&email, &code].into_iter().map(|field| {
            cx.subscribe(field, |this: &mut SignIn, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Submit(_) => this.submit(cx),
                TextFieldEvent::Cancel => cx.emit(Outcome::Cancelled),
                TextFieldEvent::Changed => cx.notify(),
            })
        }).collect();
        Self {
            description: account.read(cx).holder_away.as_ref().map_or_else(|| description.to_owned(), |offer| offer.message.clone()),
            account, title, order, focus_next: Some(email.clone()), email, code,
            key: kuvo_box::ids::sign_in(), challenge: None, busy: false, problem: None, _subscriptions: subscriptions,
        }
    }

    fn field(&self) -> &Entity<TextField> {
        if self.challenge.is_some() { &self.code } else { &self.email }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let input = self.field().read(cx).text().trim().to_owned();
        if self.busy || input.is_empty() {
            return;
        }
        self.busy = true;
        self.problem = None;
        self.field().update(cx, |field, cx| field.set_read_only(true, cx));
        cx.notify();
        let account = self.account.read(cx);
        let client = account.client().clone();
        let challenge = self.challenge.as_ref().map(|sent| sent.challenge_id.clone());
        let key = self.key.clone();
        let work = move || match challenge {
            Some(id) => client.sign_in_verify(&id, &input).map(|_| Reply::Verified),
            None => client.sign_in_start(&input, &key).map(Reply::Sent),
        };
        if !account.live() {
            return self.finish(work(), cx);
        }
        // Verification can complete after Cancel. Refresh the account in that case too,
        // but only a still-open sheet can continue to the caller's next step.
        let account = self.account.clone();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            let verified = matches!(done, Ok(Reply::Verified));
            if this.update(cx, |this, cx| this.finish(done, cx)).is_err() && verified {
                account.update(cx, |account, cx| account.refresh(cx));
            }
        }).detach();
    }

    fn finish(&mut self, done: kuvo_box::Result<Reply>, cx: &mut Context<Self>) {
        self.busy = false;
        self.field().update(cx, |field, cx| field.set_read_only(false, cx));
        match done {
            Ok(Reply::Sent(sent)) => self.challenge = Some(sent),
            Ok(Reply::Verified) => {
                self.account.update(cx, |account, cx| account.refresh(cx));
                return cx.emit(Outcome::Verified);
            }
            Err(error) => {
                self.problem = Some(said(&error));
                self.code.update(cx, |field, cx| field.set_text("", cx));
            }
        }
        self.focus_next = Some(self.field().clone());
        cx.notify();
    }
}

impl Render for SignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(field) = self.focus_next.take() {
            window.focus(&field.read(cx).focus_handle(cx), cx);
        }
        let (title, line, go) = if self.challenge.is_some() {
            ("Enter the code", format!("We sent an 8-character code to {}.", self.email.read(cx).text().trim()), "Sign In")
        } else {
            (self.title, self.description.to_owned(), "Send Code")
        };
        let ready = !self.field().read(cx).text().trim().is_empty();
        let width = if self.order.is_some() { kuvo_ui::ModalWidth::Medium } else { kuvo_ui::ModalWidth::Small };
        let order = self.order.as_ref().map(|order| super::checkout::order(order, cx));
        let card = kuvo_ui::Modal::new("plans-sign-in").occlude().width(width)
            .title(title)
            .description(line)
            .children(order)
            .child(self.field().clone())
            .children(self.problem.clone().map(|problem| kuvo_ui::Notice::said("plans-sign-in-problem", kuvo_ui::Tone::Error, problem)))
            .button(Button::new("plans-sign-in-cancel", "Cancel").ghost().on_click(cx.listener(|_, _, _, cx| cx.emit(Outcome::Cancelled))))
            .button(Button::new("plans-sign-in-go", go).primary().disabled(!ready || self.busy).loading(self.busy).on_click(cx.listener(|this, _, _, cx| this.submit(cx))));
        crate::overlay::sheet("plans-sheet", card, crate::overlay::closing(cx, |_: &mut Self, _, cx| cx.emit(Outcome::Cancelled)), cx)
    }
}
