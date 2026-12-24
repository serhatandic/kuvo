//! Join Your Computers: this computer asks to join others with a code from one of them. The same
//! form opens from Welcome and from Add a Computer. Its lifetime only controls observation. The
//! local computer retains the pending request when the window closes.
use gpui::{
    AppContext as _, Context, Div, Entity, EventEmitter, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::{BoxClient, areas::DesktopJoin as State};
use kuvo_ui::{
    ActiveTheme, Button, IconName, IconSize, Notice, StyledType, TextField, TextInput,
    Tone, TypeSize,
    backdrop::backdrop,
    small::spinner,
    text_field::TextFieldEvent,
    theme::{radius, space},
};
use std::time::Duration;

pub enum JoinEvent {
    /// Left from Welcome (in Settings, Add a Computer shows again by itself).
    Back,
    ShowComputers,
}
pub struct JoinSetup {
    client: BoxClient,
    live: bool,
    settings: bool,
    /// The form shows: from the start in Welcome; in Settings once it's asked for, or while a
    /// request goes on or has ended.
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
            TextField::new(cx)
                .in_frame()
                .mono()
                .without_history()
                .grouped(4)
                .within("Code")
                .placeholder("XXXX-XXXX-XXXX")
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
    fn back(&mut self, cx: &mut Context<Self>) {
        self.clear(cx);
        if self.settings {
            self.open = false;
            self.ask("reset", None, cx);
        } else {
            cx.emit(JoinEvent::Back);
        }
    }
    fn clear(&self, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_error(None, cx);
            field.set_text("", cx);
        });
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, Some(State::Ready { .. })) {
            return;
        }
        let input = self.field.read(cx).text().to_owned();
        if input.trim().is_empty() {
            return;
        }
        self.state = Some(State::Requesting);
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
        } else if !matches!(state, State::Ready { .. }) {
            self.clear(cx);
        }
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
                .on_click(cx.listener(|this, _, _, cx| this.ask("status", None, cx)))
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
                let show = Button::new("join-show", if self.settings { "Show Computers" } else { "Continue" }).primary()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let client = this.client.clone();
                        if this.live {
                            cx.background_executor().spawn(async move {
                                let _ = client.desktop_join("reset", None);
                            }).detach();
                        } else {
                            let _ = client.desktop_join("reset", None);
                        }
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
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state = None;
                        this.ask("reset", None, cx);
                    }));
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
        if std::mem::take(&mut self.focus) {
            window.focus(&self.field.read(cx).focus_handle(cx), cx);
        }
        let c = cx.theme().colors.clone();
        let panel = self.panel(cx);
        // In Settings every step is a plain page, as Add a Computer is; Welcome has it on a card.
        let card = !self.settings;
        div()
            .relative()
            .size_full()
            .text_color(c.text)
            .when(card, |d| d.child(backdrop()))
            .child(
                div()
                    .id("join-scroll")
                    .relative()
                    .size_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .min_h_full()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .when(card, |d| d.p(space::S5).justify_center())
                            .when(!card, |d| d.px(space::S8).pb(space::S10))
                            .child(
                                panel
                                    .w_full()
                                    .flex_none()
                                    .when(!card, |d| d.max_w(px(crate::computers::PAGE_WIDTH)).pt(space::S8))
                                    .when(card, |d| {
                                        d.max_w(px(510.))
                                            .p(space::S8)
                                            .rounded(radius::CARD + space::S1)
                                            .bg(c.surface)
                                            .border_1()
                                            .border_color(c.border)
                                            .shadow(cx.theme().elevated_shadow())
                                    }),
                            ),
                    ),
            )
    }
}
