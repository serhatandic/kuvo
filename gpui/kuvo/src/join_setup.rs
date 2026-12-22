//! The same form opens directly from Welcome or from the two choices in
//! Settings. Its lifetime only controls observation. The local computer
//! retains the pending request when the window closes.
use gpui::{
    AppContext as _, Context, Div, Entity, EventEmitter, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::{BoxClient, areas::DesktopJoin as State};
use kuvo_ui::{
    ActiveTheme, Button, IconName, IconSize, ListRow, Notice, StyledType, TextField, TextInput,
    Tone, TypeSize,
    backdrop::backdrop,
    small::spinner,
    text_field::TextFieldEvent,
    theme::{radius, space},
};
use std::time::Duration;

pub enum JoinEvent {
    AddAnother,
    Back,
    ShowComputers,
}
pub struct JoinSetup {
    client: BoxClient,
    live: bool,
    choices: bool,
    entry: bool,
    state: Option<State>,
    field: Entity<TextField>,
    focus: bool,
    task: Option<Task<()>>,
}
impl EventEmitter<JoinEvent> for JoinSetup {}

impl JoinSetup {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self::open(client, live, false, cx)
    }
    pub(crate) fn settings(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self::open(client, live, true, cx)
    }
    fn open(client: BoxClient, live: bool, choices: bool, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextField::new(cx)
                .in_frame()
                .mono()
                .without_history()
                .grouped(4)
                .within("Setup code")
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
            choices,
            entry: choices,
            field,
            state: None,
            task: None,
            focus: false,
        };
        form.ask("status", None, cx);
        form
    }
    /// This computer is the one to add: on to its code.
    fn enter(&mut self, cx: &mut Context<Self>) {
        self.entry = false;
        self.focus = true;
        cx.notify();
    }
    /// The code's step with this much typed, for shots.
    pub fn show_code(&mut self, typed: &str, cx: &mut Context<Self>) {
        self.enter(cx);
        self.field.update(cx, |field, cx| field.set_text(typed, cx));
    }
    fn back(&mut self, cx: &mut Context<Self>) {
        self.clear(cx);
        if self.choices {
            self.entry = true;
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
                message: "Update Kuvo on this computer to join a setup.".into(),
            },
            Err(_) => State::Offline,
        };
        if !matches!(
            state,
            State::Ready { .. } | State::Blocked { .. } | State::Offline
        ) {
            self.entry = false;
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
        self.focus = !self.entry && matches!(state, State::Ready { .. } | State::Invalid { .. });
        self.state = Some(state);
        if self.live && self.pending() {
            self.task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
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
            Button::new("join-check", "Check again")
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.ask("status", None, cx)))
        };
        let body = col().gap(space::S5);
        if self.entry {
            let ready = matches!(self.state, Some(State::Ready { .. }));
            let description = match &self.state {
                Some(State::Blocked { message }) => message.clone(),
                Some(State::Offline) => "Couldn’t check whether this computer can join.".into(),
                None => "Checking whether this computer can join…".into(),
                _ => "Use a code from another computer.".into(),
            };
            let enter = Button::new("join-this", "Enter a code")
                .primary()
                .disabled(!ready)
                .on_click(cx.listener(|this, _, _, cx| this.enter(cx)));
            return body
                .child(title("Add a Computer".into()))
                .child(note("Which computer do you want to add?".into()))
                .child(
                    col()
                        .child(
                            ListRow::new("other", "Add another computer")
                                .description("Get a setup code or use SSH.")
                                .end_slot(Button::new("add-another", "Continue").on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(JoinEvent::AddAnother)),
                                ))
                                .in_card(true, false),
                        )
                        .child(
                            ListRow::new("this", "Join this computer to your setup")
                                .description(description)
                                .end_slot(if matches!(self.state, Some(State::Offline)) {
                                    check()
                                } else {
                                    enter
                                })
                                .in_card(false, true),
                        ),
                );
        }
        match &self.state {
            None => body.child(busy("Checking whether this computer can join…")),
            Some(State::Ready { name } | State::Invalid { name }) => {
                let invalid = matches!(self.state, Some(State::Invalid { .. }));
                let request = Button::new("join-request", "Request approval")
                    .primary()
                    .disabled(invalid || self.field.read(cx).text().trim().is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx)));
                body.child(title("Join your setup".into()))
                    .child(note("On your other computer, open Settings › Add a Computer and choose Continue. Enter the 12 letters and numbers shown there.".into()))
                    .child(col().gap(space::S2).child(label("Setup code")).child(TextInput::new(&self.field).mono()))
                    .when(invalid, |d| d.debug_selector(|| "join-invalid".into()))
                    .child(note(format!("Use only a code you made yourself. The other computers in your setup will have access to {name}.")))
                    .child(row().child(back()).child(flex()).child(request))
            }
            Some(State::Requesting) => body.child(busy("Requesting approval…")),
            Some(State::Waiting { name, number }) => body
                .debug_selector(|| "join-waiting".into())
                .child(busy("Waiting for approval"))
                .child(col().gap(space::S1).child(note(name.clone())).child(title(number.clone()).tabular()))
                .child(note("On your other computer, check the name and number in Add a Computer. If both match, choose Approve. Otherwise, choose Deny.".into())),
            Some(State::Approved { name }) => body
                .debug_selector(|| "join-approved".into())
                .child(busy("Request approved"))
                .child(title("Joining your setup…".into()))
                .child(note(format!("Keep Kuvo open while {name} joins."))),
            Some(State::Joined { name, primary }) => {
                let show = Button::new("join-show", if self.choices { "Show computers" } else { "Continue" }).primary()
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
                body.child(title(format!("{name} joined your setup")))
                    .child(Notice::inline("join-success", Tone::Success, format!("You can now use {name} and {primary} together.")).callout())
                    .child(row().child(flex()).child(show))
            }
            Some(State::Denied | State::Expired) => {
                let (id, heading, words) = if matches!(self.state, Some(State::Denied)) {
                    ("join-denied", "Request denied", "Your other computer denied the request. This computer didn’t join. To try again, get a new code in Add a Computer.")
                } else {
                    ("join-expired", "Code incorrect or expired", "Get a new code in Add a Computer on your other computer. Each code works once and lasts 15 minutes.")
                };
                let retry = Button::new("join-retry", "Enter a new code").primary()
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
                .child(note("Reconnect to check whether your other computer approved the request.".into()))
                .child(row().when(!self.choices, |d| d.child(back())).child(flex()).child(check())),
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
        // In Settings every step is a plain page, as its first is; Welcome has it on a card.
        let card = !self.choices;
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
                            .p(space::S5)
                            .when(card, |d| d.justify_center())
                            .child(
                                panel
                                    .w_full()
                                    .flex_none()
                                    .when(!card, |d| d.max_w(px(564.)).pt(space::S5))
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
