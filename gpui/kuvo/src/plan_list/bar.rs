//! The bar at a message box while its agent isn't signed in: what's missing, on which computer,
//! and Sign In. What the sign-in asks for opens in the small card at the bar.

use gpui::{AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::queue::Action;
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconSize, StyledType as _, TypeSize, menu::OwnTrigger, small::spinner, theme::space};

use super::card::{Card, WIDTH};
use super::sign_ins::{Now, SignIns};
use super::{PlanList, tile_name};

/// What it asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needed {
    /// The account, by its key among the sign-ins there; none where no agent is known to be used.
    pub key: Option<String>,
    /// What it says before anything goes on.
    pub words: SharedString,
    /// Something was sent, and waits for it.
    pub waits: bool,
    /// It isn't tried by itself any more, its account refused twice in a row: the person can.
    pub resumes: Option<Action>,
}

/// What it asks of whoever holds it.
pub enum Asks {
    /// The list of plans there.
    AnotherPlan,
    /// What waits is tried again as it is.
    Resume,
    /// Its account is signed in to: how the conversation stands is read again.
    SignedIn,
    /// Another there is.
    AnotherSignedIn,
}

pub struct SignInBar {
    needed: Needed,
    list: Entity<PlanList>,
    sign_ins: Entity<SignIns>,
    /// Its account was seen signed out, or being signed in to; and then signed in to.
    was_out: bool,
    signed_in: bool,
    /// Those signed in to there, once they were read.
    others: Option<Vec<String>>,
    _watch: [Subscription; 2],
}

impl EventEmitter<Asks> for SignInBar {}

impl SignInBar {
    pub fn new(needed: Needed, sign_ins: Entity<SignIns>, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| PlanList::in_app(sign_ins.clone(), cx));
        let watch = [
            cx.observe(&sign_ins, |this: &mut Self, _, cx| this.follow(cx)),
            cx.observe(&list, |_, _, cx| cx.notify()),
        ];
        Self { needed, list, sign_ins, was_out: false, signed_in: false, others: None, _watch: watch }
    }

    pub fn needed(&self) -> &Needed {
        &self.needed
    }

    pub fn sign_ins(&self) -> &Entity<SignIns> {
        &self.sign_ins
    }

    /// The same bar, for what's needed now. Another account's starts from its beginning.
    pub fn needs(&mut self, needed: Needed, cx: &mut Context<Self>) {
        if self.needed == needed {
            return;
        }
        if self.needed.key != needed.key {
            (self.was_out, self.signed_in) = (false, false);
        }
        self.needed = needed;
        cx.notify();
    }

    /// Its account was signed in to, and what waited for it still does.
    pub fn still_needed(&mut self, cx: &mut Context<Self>) {
        (self.was_out, self.signed_in) = (false, false);
        cx.notify();
    }

    /// All it shows, in a line: `…` while something goes on, its words, and its buttons.
    #[cfg(feature = "stand-in")]
    pub fn said(&self, cx: &mut Context<Self>) -> String {
        let (words, busy, buttons) = self.says(&self.now(cx), self.list.read(cx).has_card(), cx);
        let buttons = buttons.iter().filter_map(Button::words).map(|label| format!(" [{label}]")).collect::<String>();
        format!("{}{words}{buttons}", if busy { "… " } else { "" })
    }

    fn now(&self, cx: &gpui::App) -> Now {
        self.needed.key.as_ref().map_or(Now::Out { does: None, says: None }, |key| self.sign_ins.read(cx).now_of(key, cx))
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = self.needed.key.as_ref().map(|key| self.sign_ins.read(cx).now_of(key, cx));
        // (Said to be signed in to while its conversation waits for it: an old reading, or its
        // sign-in ended since. Only one seen here is news.)
        match now {
            Some(Now::In) if self.was_out && !self.signed_in => {
                self.signed_in = true;
                cx.emit(Asks::SignedIn);
            }
            Some(Now::In | Now::Unknown) | None => {}
            Some(_) => (self.was_out, self.signed_in) = (true, false),
        }
        if self.sign_ins.read(cx).settled() {
            let now = self.sign_ins.read(cx).signed_in();
            let own = self.needed.key.as_ref();
            if self.others.as_ref().is_some_and(|before| now.iter().any(|key| Some(key) != own && !before.contains(key))) {
                cx.emit(Asks::AnotherSignedIn);
            }
            self.others = Some(now);
        }
        cx.notify();
    }

    /// Sign In, or Try Again.
    pub fn sign_in(&mut self, cx: &mut Context<Self>) {
        match self.needed.key.clone() {
            // (One its box no longer lists: there's nothing to sign in to but the others.)
            Some(key) if self.sign_ins.read(cx).known() && self.sign_ins.read(cx).row_of(&key, cx).is_none() => cx.emit(Asks::AnotherPlan),
            Some(key) => self.list.update(cx, |list, cx| list.sign_in_again(&key, cx)),
            None => cx.emit(Asks::AnotherPlan),
        }
    }

    /// What it says, whether something goes on, and what can be done about it.
    fn says(&self, now: &Now, card: bool, cx: &mut Context<Self>) -> (SharedString, bool, Vec<Button>) {
        let sign_ins = self.sign_ins.read(cx);
        let go = |id: &'static str, label: &'static str, cx: &mut Context<Self>| Button::new(id, label).primary().on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)));
        let other = |cx: &mut Context<Self>| Button::new("sign-in-bar-other", "Another Plan").ghost().on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::AnotherPlan)));
        let key = self.needed.key.clone();
        let stop = |cx: &mut Context<Self>| {
            let key = key.clone().unwrap_or_default();
            Button::new("sign-in-bar-cancel", "Cancel").ghost().on_click(cx.listener(move |this, _, window, cx| {
                this.sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&key, cx));
                this.list.update(cx, |list, cx| list.close_card_of(&key, window, cx));
            }))
        };
        let name = key.as_ref().and_then(|key| sign_ins.row_of(key, cx)).map(|row| row.runs).unwrap_or_default();
        match now {
            Now::Coming { cancels: true } if name.is_empty() => ("Installing…".into(), true, vec![stop(cx)]),
            Now::Coming { cancels: true } => (format!("Installing {name}…").into(), true, vec![stop(cx)]),
            Now::Coming { cancels: false } => ("Cancelling…".into(), true, Vec::new()),
            Now::Browser { says, cancels } => {
                let pages = key.as_ref().map(|key| sign_ins.page_buttons_of(key, cx)).unwrap_or_default();
                // (Nothing is left to do in the browser once its page was opened there.)
                let says = if pages.is_empty() { says.clone() } else { "Finish in your browser. It goes on here by itself.".into() };
                let stop = cancels.then(|| stop(cx));
                (says, true, pages.into_iter().map(Button::ghost).chain(stop).collect())
            }
            Now::Asks { says, .. } if card => (format!("{says}.").into(), true, vec![stop(cx)]),
            // (What it asks for was put away.)
            Now::Asks { says, .. } => {
                let key = key.clone().unwrap_or_default();
                let on = Button::new("sign-in-bar-continue", "Continue").primary().on_click(cx.listener(move |this, _, _, cx| this.list.update(cx, |list, cx| list.open_card(Card::account(&key), cx))));
                (format!("{says}.").into(), false, vec![stop(cx), on])
            }
            Now::Stopped { why, .. } => {
                let why = if self.needed.waits { format!("{why} Your message is still waiting.") } else { why.clone() };
                (why.into(), false, vec![other(cx), go("sign-in-bar-again", "Try Again", cx)])
            }
            // (How its conversation stands is read again: it's gone in a moment.)
            Now::In if self.signed_in => ("Signed in.".into(), true, Vec::new()),
            Now::In | Now::Out { .. } | Now::Unknown => {
                let first = go("sign-in-bar-go", "Sign In", cx);
                // (One quiet choice beside it: another plan is at the model's chip too.)
                let second = match &self.needed.resumes {
                    Some(resume) => Some(
                        Button::new("sign-in-bar-resume", resume.title.clone())
                            .ghost()
                            .when_some(resume.tooltip.clone(), |button, tooltip| button.tooltip(tooltip))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::Resume))),
                    ),
                    None => key.is_some().then(|| other(cx)),
                };
                (self.needed.words.clone(), false, second.into_iter().chain([first]).collect())
            }
        }
    }
}

impl Render for SignInBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = self.needed.key.clone().unwrap_or_default();
        let now = self.now(cx);
        let (name, trigger) = (tile_name(&key), OwnTrigger::new());
        // (It says itself why a sign-in stopped: the card doesn't say it again.)
        let card = (!matches!(now, Now::Stopped { .. })).then(|| self.list.update(cx, |list, cx| list.card_beside(&name, &trigger, window, cx))).flatten();
        let (words, busy, buttons) = self.says(&now, card.is_some(), cx);
        let bar = look(words, busy, buttons, cx);
        // The card stands at the bar's end, where its buttons are.
        let at = div().absolute().right_0().top_0().bottom_0().w(px(WIDTH)).max_w_full().children(card);
        let body = div().relative().w_full().child(trigger.around(bar)).child(at);
        self.list.update(cx, |list, cx| list.held(body, None, window, cx))
    }
}

/// The bar in the look of a message box, whose place it takes or which it stands at.
pub fn look(words: impl Into<SharedString>, busy: bool, buttons: impl IntoIterator<Item = Button>, cx: &gpui::App) -> gpui::Div {
    let c = &cx.theme().colors;
    let turns = busy.then(|| div().flex_none().pr(space::S1_5).child(spinner("sign-in-bar-turns", IconSize::Nav, c.text_muted)));
    div()
        .debug_selector(|| "sign-in-bar".into())
        .w_full()
        .min_h(px(58.))
        .pl(px(18.))
        .pr(space::S3)
        .py(px(10.))
        .rounded(px(16.))
        .border_1()
        .border_color(c.border_strong)
        .bg(c.surface)
        .flex()
        .items_center()
        .gap(space::S1_5)
        .children(turns)
        .child(div().debug_selector(|| "sign-in-bar-says".into()).flex_1().min_w_0().text_ui(TypeSize::Body).text_color(c.text).child(words.into()))
        .children(buttons.into_iter().map(|button| div().flex_none().child(button.size(ButtonSize::Medium))))
}
