//! Join Your Computers: this computer asks to join others with a code from one of them. The same
//! request is made from the app's first minutes, which draw it themselves (`opening::screens`), and
//! from Add a Computer, as it's drawn here. Its lifetime only controls observation. The local
//! computer retains the pending request when the window closes.
use gpui::{
    App, AppContext as _, Context, Div, Entity, EventEmitter, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::{BoxClient, areas::DesktopJoin as State};
use kuvo_ui::{
    ActiveTheme, Button, IconName, IconSize, Notice, StyledType, TextField, TextInput,
    Tone, TypeSize,
    small::spinner,
    text_field::TextFieldEvent,
    theme::space,
};
use std::time::Duration;

/// A code is three groups of four letters and numbers.
const GROUPS: usize = 3;

pub enum JoinEvent {
    /// Left from the first minutes (in Settings, Add a Computer shows again by itself).
    Back,
    ShowComputers,
}
pub struct JoinSetup {
    client: BoxClient,
    live: bool,
    settings: bool,
    /// The form shows: from the start in the first minutes; in Settings once it's asked for, or
    /// while a request goes on or has ended.
    open: bool,
    state: Option<State>,
    field: Entity<TextField>,
    focus: bool,
    task: Option<Task<()>>,
}
impl EventEmitter<JoinEvent> for JoinSetup {}

impl JoinSetup {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self::made(client, live, false, cx)
    }
    pub(crate) fn settings(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self::made(client, live, true, cx)
    }
    fn made(client: BoxClient, live: bool, settings: bool, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            let field = TextField::new(cx).in_frame().mono().without_history().grouped(4).within("Code");
            if settings { field.placeholder("XXXX-XXXX-XXXX") } else { field.in_places(GROUPS) }
        });
        cx.subscribe(
            &field,
            |this: &mut Self, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => {
                    if let Some(State::Invalid { name }) = &this.state {
                        this.state = Some(State::Ready { name: name.clone() });
                        this.field.update(cx, |f, cx| f.set_error(None, cx));
                    }
                    cx.notify();
                }
                TextFieldEvent::Submit(_) => this.submit(cx),
                TextFieldEvent::Cancel => this.back(cx),
            },
        )
        .detach();
        let mut form = Self {
            client,
            live,
            settings,
            open: !settings,
            field,
            state: None,
            task: None,
            focus: false,
        };
        form.ask("status", None, cx);
        form
    }
    /// Whether it's known how this computer stands about joining others.
    pub(crate) fn known(&self) -> bool {
        self.state.is_some()
    }
    /// Whether the form shows, in Add a Computer's place.
    pub(crate) fn shown(&self) -> bool {
        self.open
    }
    /// Whether Add a Computer offers it: this computer can join others.
    pub(crate) fn offered(&self) -> bool {
        !self.open && matches!(self.state, Some(State::Ready { .. }))
    }
    /// On to the code from the other computer.
    pub(crate) fn begin(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        self.focus = true;
        cx.notify();
    }
    /// The code's step with this much typed, for shots.
    pub fn show_code(&mut self, typed: &str, cx: &mut Context<Self>) {
        self.begin(cx);
        self.field.update(cx, |field, cx| field.set_text(typed, cx));
    }
    /// How it stands with joining others, as the box says (none: it hasn't yet).
    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }
    pub fn field(&self) -> &Entity<TextField> {
        &self.field
    }
    /// Whether all of a code is there, to ask with.
    pub fn can_ask(&self, cx: &App) -> bool {
        let letters = self.field.read(cx).text().chars().filter(char::is_ascii_alphanumeric).count();
        matches!(self.state, Some(State::Ready { .. })) && letters == 4 * GROUPS
    }
    pub(crate) fn back(&mut self, cx: &mut Context<Self>) {
        self.clear(cx);
        let action = if matches!(self.state, Some(State::Requesting | State::Waiting { .. } | State::Offline)) {
            "withdraw"
        } else {
            "reset"
        };
        if self.settings {
            self.open = false;
            self.ask(action, None, cx);
        } else {
            // Back is available even before the local request returns.
            // Keep that submission ahead of its withdrawal.
            let submitting = if matches!(self.state, Some(State::Requesting)) { self.task.take() } else { None };
            self.dismiss(action, submitting, cx);
            cx.emit(JoinEvent::Back);
        }
    }
    /// How a request ended was read: the box needn't say it again. (One that goes on, goes on.)
    pub(crate) fn put_away(&self, cx: &mut Context<Self>) {
        self.dismiss("reset", None, cx);
    }
    fn dismiss(&self, action: &'static str, submitting: Option<Task<()>>, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let dismiss = move || drop(client.desktop_join(action, None));
        if self.live {
            cx.spawn(async move |_, cx| {
                if let Some(task) = submitting {
                    task.await;
                }
                cx.background_executor().spawn(async move { dismiss() }).await;
            }).detach();
        } else {
            dismiss();
        }
    }
    /// Another code, after one that led nowhere.
    pub(crate) fn new_code(&mut self, cx: &mut Context<Self>) {
        self.state = None;
        self.clear(cx);
        self.ask("reset", None, cx);
    }
    pub(crate) fn check(&mut self, cx: &mut Context<Self>) {
        self.ask("status", None, cx);
    }
    /// Hears how it stands now (shots, where nothing asks by itself).
    #[cfg(feature = "stand-in")]
    pub fn hear(&mut self, cx: &mut Context<Self>) {
        self.check(cx);
    }
    /// Whether the keyboard goes to the code now: said once.
    pub(crate) fn takes_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus)
    }
    fn clear(&self, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_error(None, cx);
            field.set_text("", cx);
        });
    }
    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, Some(State::Ready { .. })) {
            return;
        }
        let input = self.field.read(cx).text().to_owned();
        if input.trim().is_empty() {
            return;
        }
        self.state = Some(State::Requesting);
        self.field.update(cx, |field, cx| field.set_disabled(true, cx));
        self.ask("request", Some(input), cx);
    }
    fn ask(&mut self, action: &'static str, code: Option<String>, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let work = move || client.desktop_join(action, code.as_deref());
        if !self.live {
            self.receive(work(), cx);
            return;
        }
        cx.notify();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| this.receive(result, cx)).ok();
        }));
    }
    fn receive(&mut self, answer: kuvo_box::Result<State>, cx: &mut Context<Self>) {
        let state = match answer {
            Ok(state) => state,
            Err(error) if matches!(error.status(), Some(404 | 405)) => State::Blocked {
                message: "Update Kuvo on this computer first.".into(),
            },
            Err(_) => State::Offline,
        };
        if !matches!(
            state,
            State::Ready { .. } | State::Blocked { .. } | State::Offline
        ) {
            self.open = true;
        }
        if matches!(state, State::Invalid { .. }) {
            self.field.update(cx, |field, cx| {
                field.set_error(
                    Some("Check the letters and numbers. No request was sent.".into()),
                    cx,
                )
            });
        } else if self.settings && !matches!(state, State::Ready { .. }) {
            // (In the first minutes the code stays while its screen goes, until another's wanted.)
            self.clear(cx);
        }
        // (What's asked with stands as it is while it's asked.)
        let asks = matches!(state, State::Requesting);
        self.field.update(cx, |field, cx| field.set_disabled(asks, cx));
        self.focus = self.open && matches!(state, State::Ready { .. } | State::Invalid { .. });
        self.state = Some(state);
        // (Unknown while it isn't open: asked again, for Add a Computer's row.)
        let unknown = !self.open && matches!(self.state, Some(State::Offline));
        if self.live && (self.pending() || unknown) {
            let wait = Duration::from_secs(if unknown { 10 } else { 1 });
            self.task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| this.ask("status", None, cx))
                    .ok();
            }));
        }
        cx.notify();
    }
    fn pending(&self) -> bool {
        matches!(
            self.state,
            Some(State::Requesting | State::Waiting { .. } | State::Approved { .. })
        )
    }
    pub(crate) fn tick(&mut self, cx: &mut Context<Self>) {
        if !self.live && self.pending() {
            self.ask("status", None, cx);
        }
    }
    fn panel(&self, cx: &mut Context<Self>) -> Div {
        let c = cx.theme().colors.clone();
        let col = || div().flex().flex_col();
        let row = || div().flex().items_center().gap(space::S2);
        let flex = || div().flex_1();
        let label = |s: &'static str| div().text_ui(TypeSize::Body).medium().child(s);
        let title = |s: String| div().debug_selector(|| "join-title".into()).text_ui(TypeSize::Title).medium().child(s);
        let note = |s: String| {
            div()
                .text_ui(TypeSize::Body)
                .text_color(c.text_muted)
                .child(s)
        };
        let back = || {
            Button::new("join-back", "Back")
                .ghost()
                .icon(IconName::ChevronLeft)
                .hanging()
                .on_click(cx.listener(|this, _, _, cx| this.back(cx)))
        };
        let busy = |s: &'static str| {
            row()
                .child(spinner("join-spinner", IconSize::Nav, c.icon))
                .child(label(s))
        };
        let check = || {
            Button::new("join-check", "Check Again")
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.check(cx)))
        };
        let body = col().gap(space::S5);
        match &self.state {
            None => body.child(title("Join Your Computers".into())).child(busy("Checking whether this computer can join…")),
            Some(State::Ready { name } | State::Invalid { name }) => {
                let invalid = matches!(self.state, Some(State::Invalid { .. }));
                let request = Button::new("join-request", "Ask to Join")
                    .primary()
                    .disabled(invalid || self.field.read(cx).text().trim().is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx)));
                body.child(title("Join Your Computers".into()))
                    .child(note("On your other computer, open Settings › Add a Computer. Enter the 12 letters and numbers shown there.".into()))
                    .child(col().gap(space::S2).child(label("Code")).child(TextInput::new(&self.field).mono()))
                    .when(invalid, |d| d.debug_selector(|| "join-invalid".into()))
                    .child(note(format!("Use only a code you made yourself. Your other computers will have access to {name}.")))
                    .child(row().child(back()).child(flex()).child(request))
            }
            Some(State::Requesting) => body.child(title("Join Your Computers".into())).child(busy("Asking your other computer…")),
            Some(State::Waiting { name, number }) => body
                .debug_selector(|| "join-waiting".into())
                .child(title("Join Your Computers".into()))
                .child(busy("Waiting until you allow it"))
                .child(col().gap(space::S1).child(note(name.clone())).child(div().text_ui(TypeSize::Title).medium().tabular().child(number.clone())))
                .child(note("On your other computer, check the name and number in Add a Computer. If both match, press Allow. Otherwise, press Don’t Allow.".into())),
            Some(State::Approved { name }) => body
                .debug_selector(|| "join-approved".into())
                .child(title("Join Your Computers".into()))
                .child(busy("Allowed. Joining your computers…"))
                .child(note(format!("Keep Kuvo open while {name} joins."))),
            Some(State::Joined { name, primary }) => {
                let show = Button::new("join-show", "Show Computers").primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.put_away(cx);
                        cx.emit(JoinEvent::ShowComputers);
                    }));
                body.child(title(format!("{name} joined your computers")))
                    .child(Notice::inline("join-success", Tone::Success, format!("You can now use {name} and {primary} together.")).callout())
                    .child(row().child(flex()).child(show))
            }
            Some(State::Denied | State::Expired) => {
                let (id, heading, words) = if matches!(self.state, Some(State::Denied)) {
                    ("join-denied", "Not allowed", "You didn’t allow it on your other computer, so this one didn’t join. To try again, get a new code there in Add a Computer.")
                } else {
                    ("join-expired", "That code no longer works", "Get a new one in Add a Computer on your other computer. Each works once, for 15 minutes.")
                };
                let retry = Button::new("join-retry", "Enter a New Code").primary()
                    .on_click(cx.listener(|this, _, _, cx| this.new_code(cx)));
                body.debug_selector(move || id.into())
                    .child(title(heading.into()))
                    .child(note(words.into()))
                    .child(row().child(back()).child(flex()).child(retry))
            }
            Some(State::Blocked { message }) => body
                .child(title("This computer can’t join".into()))
                .child(note(message.clone()))
                .child(row().child(back())),
            Some(State::Offline) => body
                .child(title("Couldn’t check the request".into()))
                .child(note("Reconnect to see whether you allowed it on your other computer.".into()))
                .child(row().child(back()).child(flex()).child(check())),
        }
    }
}

impl Render for JoinSetup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.takes_focus() {
            window.focus(&self.field.read(cx).focus_handle(cx), cx);
        }
        // Every step is a plain page, as Add a Computer is.
        let page = div().min_h_full().w_full().flex().flex_col().items_center().px(space::S8).pb(space::S10);
        let panel = self.panel(cx).w_full().flex_none().max_w(px(crate::computers::PAGE_WIDTH)).pt(space::S8);
        div()
            .id("join-scroll")
            .size_full()
            .text_color(cx.theme().colors.text)
            .overflow_y_scroll()
            .child(page.child(panel))
    }
}
