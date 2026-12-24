//! The Help sheet. The local computer keeps the draft and sends it only on request.
use super::*;
use kuvo_box::help::{Draft, Environment, State};
use kuvo_ui::{Button, CouldntLoad, LoadingLabel, Modal, ModalWidth, Notice, TextInput, Tone, small::Checkbox, text_field::{TextField, TextFieldEvent}, theme::space};

impl Workspace {
    pub fn show_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.lister.clone().unwrap_or_else(|| self.client.clone());
        let return_to = self.focus.clone();
        let sheet = self
            .feedback
            .get_or_insert_with(|| cx.new(|cx| Feedback::new(client, return_to, window, cx)));
        sheet.update(cx, |sheet, cx| {
            sheet.open = true;
            sheet.focus_next = true;
            if sheet.stage == Stage::Closed {
                sheet.load(cx);
            }
            cx.notify();
        });
        cx.notify();
    }
}

#[derive(PartialEq)]
enum Stage {
    Closed,
    Loading,
    ReadFailed,
    Editing,
    Sending,
    Failed(State, Option<u64>),
    SaveFailed,
    Sent,
}

pub(super) struct Feedback {
    client: BoxClient,
    return_to: FocusHandle,
    focus: FocusHandle,
    focus_next: bool,
    open: bool,
    stage: Stage,
    message: Entity<TextField>,
    reply: Entity<TextField>,
    details: Option<Environment>,
    include: bool,
    // One write at a time. While saving, remember only the latest edit or the explicit send.
    displayed: Draft,
    attempt: Option<String>,
    writing: bool,
    pending: bool,
    task: Option<Task<()>>,
}

impl Feedback {
    fn new(client: BoxClient, return_to: FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Drain a save already in flight before writing the final edit. Never initiate
        // a send from a quit callback. The next launch can resume the saved draft.
        cx.on_app_quit(|this, cx| {
            let task = this.task.take();
            let save = std::mem::take(&mut this.pending) || this.stage == Stage::SaveFailed;
            let final_edit = save.then(|| (this.client.clone(), this.draft(cx)));
            let executor = cx.background_executor().clone();
            async move {
                if let Some(task) = task {
                    task.await;
                }
                if let Some((client, draft)) = final_edit {
                    let _ = executor.spawn(async move { client.feedback(&draft, None) }).await;
                }
            }
        })
        .detach();
        let message = cx.new(|cx| {
            TextField::new(cx)
                .in_frame()
                .tab_stop()
                .multi_line(5, 8)
                .submits_on_enter(false)
                .placeholder("What would you change about Kuvo?")
        });
        let reply = cx.new(|cx| TextField::new(cx).in_frame().tab_stop().placeholder("you@example.com"));
        for field in [&message, &reply] {
            cx.subscribe_in(field, window, |this, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Changed => this.changed(cx),
                TextFieldEvent::Cancel => this.close(window, cx),
                TextFieldEvent::Submit(_) => {}
            })
            .detach();
        }
        Self {
            client,
            return_to,
            focus: cx.focus_handle(),
            focus_next: true,
            open: true,
            stage: Stage::Closed,
            message,
            reply,
            details: None,
            include: false,
            displayed: Draft::default(),
            attempt: None,
            writing: false,
            pending: false,
            task: None,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        if matches!(self.stage, Stage::Sent | Stage::ReadFailed | Stage::Editing) && !self.writing {
            self.stage = Stage::Closed;
        }
        window.focus(&self.return_to, cx);
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.stage = Stage::Loading;
        let client = self.client.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let form = cx.background_executor().spawn(async move { client.feedback_form() }).await;
            this.update(cx, |this, cx| {
                match form {
                    Ok(form) => {
                        this.displayed = form.draft.clone();
                        this.details = Some(form.environment);
                        this.include = form.draft.environment.is_some();
                        this.message.update(cx, |field, cx| field.set_text(form.draft.message, cx));
                        this.reply
                            .update(cx, |field, cx| field.set_text(form.draft.reply_email.unwrap_or_default(), cx));
                        this.stage = Stage::Editing;
                    }
                    Err(_) => this.stage = Stage::ReadFailed,
                }
                this.focus_next = true;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn draft(&self, cx: &App) -> Draft {
        let reply = self.reply.read(cx).text().trim();
        Draft {
            message: self.message.read(cx).text().to_owned(),
            reply_email: (!reply.is_empty()).then(|| reply.to_owned()),
            environment: if self.include { self.details.clone() } else { None },
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Editing | Stage::Failed(..) | Stage::SaveFailed) {
            return;
        }
        let draft = self.draft(cx);
        // Loading fields emits the same events as typing. Never write a stale read back.
        if draft == self.displayed {
            return;
        }
        self.attempt = None;
        self.displayed = draft;
        self.stage = Stage::Editing;
        self.write(cx);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Editing | Stage::Failed(..) | Stage::SaveFailed) || !self.draft(cx).valid() {
            return;
        }
        self.attempt.get_or_insert_with(kuvo_box::ids::feedback);
        self.stage = Stage::Sending;
        self.read_only(true, cx);
        self.write(cx);
    }

    fn read_only(&self, locked: bool, cx: &mut Context<Self>) {
        for field in [&self.message, &self.reply] {
            field.update(cx, |field, cx| field.set_read_only(locked, cx));
        }
    }

    fn write(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.writing {
            self.pending = true;
            return;
        }
        self.writing = true;
        let send = self.stage == Stage::Sending;
        let attempt = if send { self.attempt.clone() } else { None };
        let client = self.client.clone();
        let draft = self.draft(cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.feedback(&draft, attempt.as_deref()) })
                .await;
            this.update(cx, |this, cx| {
                this.writing = false;
                if std::mem::take(&mut this.pending) {
                    this.write(cx);
                    return;
                }
                this.read_only(false, cx);
                this.stage = match result {
                    Ok(answer) if send && answer.state == State::Sent => {
                        this.message.update(cx, |field, cx| field.set_text("", cx));
                        this.reply.update(cx, |field, cx| field.set_text("", cx));
                        this.displayed = Draft::default();
                        this.attempt = None;
                        this.include = false;
                        this.focus_next = true;
                        if this.open { Stage::Sent } else { Stage::Closed }
                    }
                    Ok(answer) if !send && answer.state == State::Saved => {
                        if this.open {
                            Stage::Editing
                        } else {
                            Stage::Closed
                        }
                    }
                    Ok(answer) => Stage::Failed(answer.state, answer.retry_after_seconds),
                    Err(_) if send => Stage::Failed(State::Uncertain, None),
                    Err(_) => Stage::SaveFailed,
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// The sheet's frame: the same while its draft is read, when it couldn't be, and as the form.
    fn frame(id: &'static str) -> Modal {
        Modal::new(id, "Send Feedback").bars().width(ModalWidth::Large).description("Your message goes privately to the Kuvo team.")
    }

    fn close_button(cx: &Context<Self>) -> Button {
        Button::new("feedback-close", "Close").ghost().on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
    }

    /// The sheet with its fields in it, found as `id`.
    fn fields(&self, id: &'static str, cx: &Context<Self>) -> Modal {
        let c = &cx.theme().colors;
        let draft = self.draft(cx);
        let sending = self.stage == Stage::Sending;
        let label = |text: &'static str| div().text_ui(TypeSize::Small).medium().text_color(c.text).child(text);
        let group = || div().flex().flex_col().gap(space::S1_5).flex_none();
        // (Not known while the draft is read: only the line's room is seen then.)
        let include = self.details.as_ref().map_or_else(|| "Include Kuvo".to_owned(), |details| format!("Include Kuvo {} and {}", details.version, details.os));
        let sheet = cx.entity().downgrade();
        Self::frame(id)
            .child(
                group()
                    .child(label("Message"))
                    .child(TextInput::new(&self.message).multi_line(5))
                    .when(!draft.message.is_empty() && !draft.valid_message(), |d| {
                        d.child(Notice::said(
                            "feedback-length",
                            Tone::Warning,
                            "Write 10 to 5,000 characters.",
                        ))
                    }),
            )
            .child(
                group()
                    .child(label("Email for replies (optional)"))
                    .child(TextInput::new(&self.reply))
                    .when(
                        draft
                            .reply_email
                            .as_deref()
                            .is_some_and(|email| !kuvo_box::help::mailbox(email)),
                        |d| {
                            d.child(Notice::said(
                                "feedback-email-error",
                                Tone::Error,
                                "Enter one email address or leave this blank.",
                            ))
                        },
                    ),
            )
            .child(
                group()
                    .pb(space::S2)
                    .child(
                        Checkbox::new("feedback-details", self.include)
                            .disabled(sending)
                            .label(include)
                            .on_change(move |include, _, cx| {
                                sheet
                                    .update(cx, |this, cx| {
                                        this.include = include;
                                        this.changed(cx);
                                    })
                                    .ok();
                            }),
                    )
                    .child(
                        div()
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .child("No chats, logs or screenshots are attached."),
                    ),
            )
    }

    fn form(&self, cx: &Context<Self>) -> Modal {
        let valid = self.draft(cx).valid();
        let sending = self.stage == Stage::Sending;
        let failed = matches!(self.stage, Stage::Failed(..));
        let sheet = self.fields("feedback-form", cx);
        let sheet = if let Stage::Failed(state, seconds) = self.stage {
            let reason: String = match state {
                State::Offline => "You’re offline. Reconnect and try again.".into(),
                State::Uncertain => "We couldn’t confirm delivery. Try again.".into(),
                State::DetailsChanged => "Kuvo changed. Uncheck the version and system before trying again.".into(),
                State::Invalid => "Check your message and email, then try again.".into(),
                State::Limited => seconds.map_or_else(
                    || "Try again in a few minutes.".into(),
                    |s| {
                        if s <= 60 {
                            "Try again in a minute.".into()
                        } else {
                            format!("Try again in {} minutes.", s.div_ceil(60))
                        }
                    },
                ),
                _ => "Couldn’t reach Kuvo. Try again in a moment.".into(),
            };
            sheet
                .footer_top(
                    Notice::inline("feedback-failed", Tone::Error, "Couldn’t send feedback")
                        .detail(reason)
                        .callout(),
                )
                .footer_start(
                    Button::new("feedback-copy", "Copy Message")
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.message.read(cx).text().to_owned()));
                        })),
                )
        } else if self.stage == Stage::SaveFailed {
            sheet.footer_top(
                Notice::inline("feedback-save-error", Tone::Error, "Couldn’t save this draft.")
                    .detail("Copy your message before quitting Kuvo.")
                    .callout()
                    .action("Try Again", cx.listener(|this, _, _, cx| this.write(cx))),
            )
        } else {
            sheet
        };
        sheet
            .button(Self::close_button(cx))
            .button(
                Button::new(
                    if failed { "feedback-retry" } else { "feedback-send" },
                    if failed {
                        "Try Again"
                    } else if sending {
                        "Sending…"
                    } else {
                        "Send Feedback"
                    },
                )
                .primary()
                .pill()
                .loading(sending)
                .disabled(!valid || sending)
                .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            )
    }
}

impl Render for Feedback {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        if std::mem::take(&mut self.focus_next) {
            if matches!(self.stage, Stage::Editing | Stage::Failed(..) | Stage::SaveFailed) {
                window.focus(&self.message.focus_handle(cx), cx);
            } else {
                window.focus(&self.focus, cx);
            }
        }
        let card = match self.stage {
            Stage::Closed | Stage::Loading => {
                self.fields("feedback-loading", cx).unread(LoadingLabel::new("feedback-read", "Loading draft…")).button(Self::close_button(cx))
            }
            Stage::ReadFailed => self
                .fields("feedback-unavailable", cx)
                .unread(CouldntLoad::new("feedback-load-error", "Couldn’t Read Your Draft").quiet())
                .button(Self::close_button(cx))
                .button(Button::new("feedback-load-error-retry", "Try Again").primary().pill().on_click(cx.listener(|this, _, _, cx| this.load(cx)))),
            Stage::Sent => Modal::new("feedback-sent", "Feedback sent")
                .w(px(274.))
                .description("Thanks for helping us improve Kuvo.")
                .button(
                    Button::new("feedback-done", "Done")
                        .primary()
                        .pill()
                        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                ),
            _ => self.form(cx),
        };
        let card = card.max_h_full().occlude().on_click(|_, _, cx| cx.stop_propagation());
        let scrim = crate::overlay::backdrop("feedback-scrim", crate::overlay::closing(cx, Self::close), cx)
            .flex()
            .items_center()
            .justify_center()
            .p(space::S6)
            .tab_group()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let mods = event.keystroke.modifiers;
                match event.keystroke.key.as_str() {
                    "escape" => this.close(window, cx),
                    "enter" if mods.platform || mods.control => this.send(cx),
                    "tab" if mods.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(card);
        crate::overlay::over_window(scrim)
    }
}
