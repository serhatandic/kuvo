//! Each kind of ask as [`AskFrame`]'s parts: what it's about, what the person gives, and the
//! buttons, always no first and yes last.
use super::*;
use kuvo_ui::{AskFact, AskFrame, AskOption, TextInput};

/// The room a card's middle has, of its window's height: past it, that scrolls.
pub(super) const SHARE: f32 = 0.46;
/// How long an answer's label can get before it's cut (all of it shows on hover).
const LABEL: gpui::Pixels = px(260.);

impl AskCard {
    /// The frame of the ask shown: who asks, the ask, whether something stands still for it, and
    /// which of several it is.
    pub(super) fn frame(&self, title: impl IntoElement, line: Option<String>, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        self.framed("ask", title, line, window, cx)
    }

    pub(super) fn framed(&self, id: &str, title: impl IntoElement, line: Option<String>, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let shown = self.shown();
        let lead = shown.map_or_else(|| IconName::Question.into(), |ask| self.lead(ask, kuvo_ui::ask::LEAD));
        let line = match &self.asker {
            Some(asker) => Some(match line.filter(|line| !line.trim().is_empty()) {
                Some(line) => format!("{} asks · {line}", asker.name),
                None => format!("{} asks", asker.name),
            }),
            None => line,
        };
        let mut frame = AskFrame::new(self.named(id), lead, title)
            .line(line)
            .waits(shown.is_some_and(waits))
            .most_height(window.viewport_size().height * SHARE)
            .scroll(&self.scroll)
            .lifted()
            .focused(self.focus.is_focused(window) && window.last_input_was_keyboard());
        if let Some(pager) = self.pager(cx) {
            frame = frame.end(pager);
        }
        frame.end(self.fold_button(cx))
    }

    fn pager(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let count = self.place.count();
        let index = self.place.index().unwrap_or(0);
        // A locally shortened list (answered or unsupported asks) has its own positions
        // until the next list arrives.
        let words = if self.as_told && self.shown().and_then(Ask::of).is_some() {
            self.shown().and_then(Ask::of).map(str::to_owned)
        } else {
            self.place.words()
        };
        let step = |id: &str, icon: IconName, name: &'static str| Button::icon_only(SharedString::from(self.named(id)), icon, name).accessible_name(name).size(ButtonSize::Small);
        words.map(|words| {
            let pager = self.named("ask-pager");
            div()
                .flex()
                .items_center()
                .gap(space::S0_5)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(step("ask-before", IconName::ChevronLeft, "Previous").disabled(index == 0).on_click(cx.listener(move |this, _, _, cx| this.show(index.saturating_sub(1), cx))))
                .child(div().debug_selector(move || pager).child(words))
                .child(step("ask-after", IconName::ChevronRight, "Next").disabled(index + 1 >= count).on_click(cx.listener(move |this, _, _, cx| this.show(index + 1, cx))))
                .into_any_element()
        })
    }

    /// Why the last answer didn't go, before anything else the foot says.
    pub(super) fn with_failure(&self, frame: AskFrame) -> AskFrame {
        match self.failure() {
            Some(why) => frame.said(Some(kuvo_ui::Tone::Error), why),
            None => frame,
        }
    }

    pub(super) fn button(&self, id: &str, label: impl Into<SharedString>) -> Button {
        Button::new(SharedString::from(self.named(id)), label).size(ButtonSize::Small)
    }

    /// The buttons of an ask answered with a yes: no, then always, then once. The one pressed turns
    /// while its answer is on its way.
    pub(super) fn answers(&self, mut frame: AskFrame, choices: &[Choice], cx: &mut Context<Self>) -> AskFrame {
        let busy = self.answering.is_some();
        let rank = |answer: &str| match answer { "instead" => 0, "reject" => 1, "always" => 2, _ => 3 };
        let mut order: Vec<usize> = (0..choices.len()).collect();
        order.sort_by_key(|at| rank(&choices[*at].answer));
        let presentation = self.presentation;
        for at in order {
            let choice = choices[at].clone();
            let id = choice_id(&choice);
            let words: Vec<&str> = [Some(choice.title.as_str()), choice.named.as_deref(), choice.after.as_deref()].into_iter().flatten().collect();
            let turning = busy && self.pressed.as_deref() == Some(id.as_str());
            let label = words.join(" ");
            let spoken = choice.spoken.clone().unwrap_or_else(|| label.clone());
            let mut button = self.button(&id, label).accessible_name(spoken).truncate_at(LABEL).loading(turning).in_place().disabled(busy && !turning);
            if let Some(help) = &choice.help {
                button = button.tooltip(help.clone());
            }
            button = match rank(&choice.answer) {
                3 => button.primary(),
                2 => button.outlined(),
                _ => button.ghost(),
            };
            let instead = choice.answer == "instead";
            let button = button.on_click(cx.listener(move |this, _, window, cx| {
                // A refresh can put a different item at this position.
                if this.presentation == presentation && this.choices().get(at) == Some(&choice) {
                    this.choose(at, window, cx);
                }
            }));
            frame = if instead { frame.aside(button.label_color(cx.theme().colors.text_muted)) } else { frame.action(button) };
        }
        frame
    }

    pub(super) fn permission(&self, permission: &Permission, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let mut frame = self.frame(SharedString::from(permission.title.clone()), permission.message.clone(), window, cx);
        // What it would run, change or reach.
        if let Some(command) = &permission.command {
            frame = frame.part(OutputWell::new(SharedString::from(self.named(&format!("ask-command-{}", permission.id))), command.clone()));
        } else if !permission.files.is_empty() {
            for (n, file) in permission.files.iter().enumerate() {
                let view = DiffView::new(SharedString::from(self.named(&format!("ask-diff-{}-{n}", permission.id))), Rc::new(parse_patch(&file.patch))).title(file.file.clone()).counts(file.additions as usize, file.deletions as usize);
                frame = frame.part(view);
            }
        } else if !permission.resources.is_empty() {
            frame = frame.part(OutputWell::new(SharedString::from(self.named(&format!("ask-resources-{}", permission.id))), permission.resources.join("\n")));
        }
        if let Some((label, field)) = self.folder_row(permission, cx) {
            frame = frame.labelled(label, field);
        }
        frame = self.with_failure(frame);
        if !self.instead {
            return self.answers(frame, &permission.choices, cx);
        }
        let placeholder = permission.choices.iter().find(|choice| choice.answer == "instead").and_then(|choice| choice.placeholder.clone()).unwrap_or_default();
        self.words.update(cx, |field, _| field.set_placeholder(placeholder));
        let busy = self.answering.is_some();
        frame
            .part(TextInput::new(&self.words).selector(self.named("ask-instead")))
            .action(self.button("ask-instead-back", "Back").ghost().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.close_instead(cx))))
            .action(self.button("ask-instead-send", "Send").primary().loading(busy).in_place().disabled(self.words.read(cx).text().trim().is_empty()).on_click(cx.listener(|this, _, _, cx| this.submit_words(cx))))
    }

    /// A question, or several, all in sight: answers to pick, a line for the person's own words,
    /// or both.
    pub(super) fn question(&self, question: &Question, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let private = matches!(self.shown(), Some(Ask::Browser(_)));
        let several = question.questions.len() > 1;
        let (title, line) = if private { (question.title.clone(), None) } else { fold::asked_title(question) };
        let mut frame = self.frame(SharedString::from(title), line, window, cx);
        let busy = self.answering.is_some();
        // Its number keys answer one question at a time, so only that one shows them.
        let (current, presentation) = (self.at, self.presentation);
        for (at, asked) in question.questions.iter().enumerate() {
            let draft = self.drafts.get(&asked.key);
            let mut body = div().flex().flex_col().gap(space::S0_5);
            for (n, option) in asked.options.iter().enumerate() {
                let id = self.named(&option_id(at, n));
                body = body.child(
                    AskOption::new(id, option.label.clone())
                        .detail(option.description.clone())
                        .number((at == current).then_some(n + 1))
                        .many(asked.multiple)
                        .picked(draft.is_some_and(|draft| draft.picked.contains(&option.value)))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.presentation == presentation { this.pick(at, n, cx); }
                        })),
                );
            }
            // (Rows reach past the words over them, so those line up.)
            let mut body = div().when(!asked.options.is_empty(), |d| d.mx(-space::S1_5)).child(body);
            if let Some(line) = self.lines.get(&at) {
                if line.open || asked.options.is_empty() {
                    let input = TextInput::new(&line.field).selector(self.named(&words_id(at)));
                    body = body.child(div().when(!asked.options.is_empty(), |d| d.px(space::S1_5).pt(space::S1)).child(input));
                } else {
                    let n = asked.options.len();
                    body = body.child(
                        AskOption::new(self.named(&other_id(at)), "Something else…")
                            .number((at == current).then_some(n + 1))
                            .many(asked.multiple)
                            .quiet()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| this.write_own(at, window, cx))),
                    );
                }
            }
            frame = if several || private { frame.asked(asked.question.clone(), body) } else { frame.part(body) };
        }
        frame = self.with_failure(frame);
        let answered = question.questions.iter().filter(|asked| self.answered_question(&asked.key)).count();
        if several && self.failure().is_none() {
            frame = frame.said(None, format!("{answered} of {} answered", question.questions.len()));
        }
        let (no, yes) = if private { ("Not Now", "Enter") } else { ("Skip", "Answer") };
        let skipping = busy && self.pressed.as_deref() == Some("ask-dismiss");
        frame = frame.action(self.button("ask-dismiss", no).ghost().loading(skipping).in_place().disabled(busy && !skipping).on_click(cx.listener(move |this, _, _, cx| {
            if this.presentation == presentation { this.dismiss(cx); }
        })));
        // One question with one answer is answered by the press on it.
        let one_press = !several && question.questions.first().is_some_and(|asked| !asked.multiple && !asked.options.is_empty()) && !self.lines.get(&0).is_some_and(|line| line.open);
        if !one_press {
            frame = frame.action(self.button("ask-answer", yes).primary().loading(busy && !skipping).in_place().disabled(!self.can_go() || skipping).on_click(cx.listener(move |this, _, _, cx| {
                if this.presentation == presentation {
                    this.pressed = Some("ask-answer".into());
                    this.submit(cx);
                }
            })));
        }
        frame
    }

    /// Something this app can't draw: what it is, and the way to put it aside.
    pub(super) fn other(&self, title: String, message: String, dismiss: bool, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let mut frame = self.with_failure(self.frame(SharedString::from(title), Some(message), window, cx));
        if self.failure().is_none() {
            frame = frame.said(None, "This app can’t answer this kind yet.");
        }
        if dismiss {
            frame = frame.action(self.dont_answer(cx));
        }
        frame
    }

    /// Puts aside what can't be answered here. A press belongs to the ask it began on.
    pub(super) fn dont_answer(&self, cx: &mut Context<Self>) -> Button {
        let (busy, presentation) = (self.answering.is_some(), self.presentation);
        self.button("ask-dismiss", "Don’t Answer").ghost().loading(busy).in_place().on_click(cx.listener(move |this, _, _, cx| {
            if this.presentation == presentation { this.dismiss(cx); }
        }))
    }

    /// Where something is ("staging.example.com").
    pub(super) fn site(site: &str) -> AskFact {
        AskFact::new(IconName::Globe, SharedString::from(site.to_owned()))
    }
}

/// An answer's name: the first question's are the plain ones.
pub(super) fn option_id(question: usize, option: usize) -> String {
    if question == 0 { format!("ask-option-{option}") } else { format!("ask-{question}-option-{option}") }
}

pub(super) fn words_id(question: usize) -> String {
    if question == 0 { "ask-words".into() } else { format!("ask-{question}-words") }
}

pub(super) fn other_id(question: usize) -> String {
    if question == 0 { "ask-other".into() } else { format!("ask-{question}-other") }
}
