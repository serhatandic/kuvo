//! Each kind of ask as [`AskFrame`]'s parts: what it's about, what the person gives, and the
//! buttons, always no first and yes last.
use super::*;
use kuvo_ui::{AskFact, AskFrame, AskOption, TextInput};

/// The title over a chat, which its height goes without.
const OVER_CHAT: gpui::Pixels = px(52.);

/// What a question with a few answers needs, in a window however low.
const LEAST: gpui::Pixels = px(300.);

/// The tallest a card gets: half its chat's height, so what it's about can still be read over it.
pub(super) fn tallest(window: &Window) -> gpui::Pixels {
    ((window.viewport_size().height - OVER_CHAT) * 0.5).max(LEAST)
}

/// How long an answer's label can get before it's cut (all of it shows on hover).
const LABEL: gpui::Pixels = px(260.);

impl AskCard {
    /// The frame of the ask shown: who asks, the ask, whether something stands still for it, and
    /// which of several it is.
    pub(super) fn frame(&self, shown: &Shown, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        self.framed("ask", SharedString::from(shown.title.clone()), shown, window, cx).long_title(kuvo_ui::ask::is_long(&shown.title))
    }

    pub(super) fn framed(&self, id: &str, title: impl IntoElement, shown: &Shown, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let lead = self.shown().map_or_else(|| IconName::Question.into(), |ask| self.lead(ask, shown, kuvo_ui::ask::LEAD));
        // COMPAT(2027-03-11): a box before `shown` doesn't say which of a chat's bots asks; goes
        // with the app's other old-box fallbacks.
        let unnamed = self.asker.as_ref().and_then(|asker| asker.name.as_ref()).filter(|_| shown.from.is_none());
        let line = match unnamed {
            Some(name) => Some(match shown.line.as_ref().filter(|line| !line.trim().is_empty()) {
                Some(line) => format!("{name} asks · {line}"),
                None => format!("{name} asks"),
            }),
            // (A session's own ask names its agent: in a chat it's one of several.)
            None => match (self.asker.as_ref().and_then(|asker| asker.name.as_ref()), &shown.from, &shown.line) {
                (Some(name), Some(from), Some(line)) => Some(line.strip_prefix(from.name.as_str()).map_or_else(|| line.clone(), |rest| format!("{name}{rest}"))),
                _ => shown.line.clone(),
            },
        };
        // (Another session's agent is never this chat's.)
        let here = self.asker.as_ref().and_then(|asker| asker.name.as_deref()).filter(|_| shown.place.is_none());
        let asker = here.or(shown.from.as_ref().map(|from| from.name.as_str())).unwrap_or("The agent");
        let mut frame = AskFrame::new(self.named(id), lead, title)
            .line(line)
            .reason(asker, shown.reason())
            .waits(shown.waits && !self.is_taken_back())
            .most_height(tallest(window))
            .scroll(&self.scroll)
            .lifted()
            .focused(self.focus.is_focused(window) && window.last_input_was_keyboard());
        if let (Some(place), Some(open)) = (shown.place.clone(), self.opens.clone()) {
            let name = format!("Open {}", place.title);
            frame = frame.end(Button::icon_only(SharedString::from(self.named("ask-place")), IconName::ArrowRight, "Open Session")
                .accessible_name(name)
                .size(ButtonSize::Small)
                .on_click(move |_, window, cx| open(&place.session, window, cx)));
        }
        if let Some(pager) = self.pager(cx) {
            frame = frame.end(pager);
        }
        frame.end(self.fold_button(cx))
    }

    fn pager(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let among = self.among.as_ref();
        let (index, count) = among.map_or_else(|| (self.place.index().unwrap_or(0), self.place.count()), |among| (among.index, among.count));
        // A locally shortened list (answered or unsupported asks) has its own positions
        // until the next list arrives.
        let words = if among.is_some() {
            (count > 1).then(|| format!("{} of {count}", index + 1))
        } else if self.as_told && self.shown().and_then(Ask::of).is_some() {
            self.shown().and_then(Ask::of).map(str::to_owned)
        } else {
            self.place.words()
        };
        let step = |id: &str, icon: IconName, name: &'static str| Button::icon_only(SharedString::from(self.named(id)), icon, name).accessible_name(name).size(ButtonSize::Small);
        let page = |to: usize, cx: &mut Context<Self>| -> Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)> {
            match among.map(|among| among.show.clone()) {
                Some(show) => Box::new(move |_, _, cx| show(to, cx)),
                None => Box::new(cx.listener(move |this, _, _, cx| this.show(to, cx))),
            }
        };
        words.map(|words| {
            let pager = self.named("ask-pager");
            div()
                .flex()
                .items_center()
                .gap(space::S0_5)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(step("ask-before", IconName::ChevronLeft, "Previous").disabled(index == 0).on_click(page(index.saturating_sub(1), cx)))
                .child(div().debug_selector(move || pager).child(words))
                .child(step("ask-after", IconName::ChevronRight, "Next").disabled(index + 1 >= count).on_click(page(index + 1, cx)))
                .into_any_element()
        })
    }

    /// The one way on from an ask that isn't waiting any more.
    pub(super) fn closes(&self, frame: AskFrame, cx: &mut Context<Self>) -> AskFrame {
        frame.action(self.button("ask-close", "Close").outlined().on_click(cx.listener(|this, _, _, cx| this.close_taken_back(cx))))
    }

    pub(super) fn button(&self, id: &str, label: impl Into<SharedString>) -> Button {
        Button::new(SharedString::from(self.named(id)), label).size(ButtonSize::Small)
    }

    /// The buttons of an ask answered with a yes: no, then always, then once. The one pressed turns
    /// while its answer is on its way.
    pub(super) fn answers(&self, mut frame: AskFrame, choices: &[Choice], cx: &mut Context<Self>) -> AskFrame {
        if self.is_taken_back() { return self.closes(frame, cx); }
        let (busy, rests) = (self.answering.is_some(), self.rests());
        let rank = |answer: &str| match answer { "instead" => 0, "reject" => 1, "always" => 2, _ => 3 };
        let mut order: Vec<usize> = (0..choices.len()).collect();
        order.sort_by_key(|at| rank(&choices[*at].answer));
        let presentation = self.presentation;
        // (Going there moves only which button leads, so a second press is never the answer.)
        let page_first = self.page_first(cx);
        let mut page = self.page_button(cx).map(|button| if page_first { button.primary() } else { button.outlined() });
        for at in order {
            if rank(&choices[at].answer) == 3 && let Some(page) = page.take() { frame = frame.action(page); }
            let choice = choices[at].clone();
            let id = choice_id(&choice);
            let words: Vec<&str> = [Some(choice.title.as_str()), choice.named.as_deref(), choice.after.as_deref()].into_iter().flatten().collect();
            let turning = busy && self.pressed.as_deref() == Some(id.as_str());
            let mut label = words.join(" ");
            let mut spoken = choice.spoken.clone().unwrap_or_else(|| label.clone());
            if rank(&choice.answer) == 3 && self.tries_again(&id) {
                (label, spoken) = ("Try Again".into(), format!("Try Again: {spoken}"));
            }
            let mut button = self.button(&id, label).accessible_name(spoken).truncate_at(LABEL).loading(turning).in_place().disabled(rests || busy && !turning);
            if let Some(help) = &choice.help {
                button = button.tooltip(help.clone());
            }
            button = match rank(&choice.answer) {
                3 if !page_first => button.primary(),
                2 | 3 => button.outlined(),
                _ => button.ghost(),
            };
            let instead = choice.answer == "instead";
            let finder = choice.item.as_deref() == Some("finder") && self.says().about == "macPermission";
            let button = button.on_click(cx.listener(move |this, _, window, cx| {
                // A refresh can put a different item at this position.
                if this.presentation == presentation && this.choices().get(at) == Some(&choice) {
                    this.choose(at, window, cx);
                }
            }));
            frame = if finder {
                frame.part(div().flex().child(button.outlined()))
            } else if instead {
                frame.aside(button.label_color(cx.theme().colors.text_muted))
            } else {
                frame.action(button)
            };
        }
        match page {
            Some(page) => frame.action(page),
            None => frame,
        }
    }

    pub(super) fn permission(&self, permission: &Permission, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let shown = self.says();
        let mut frame = self.frame(&shown, window, cx);
        if shown.about == "macPermission" && let Some(line) = &permission.message {
            frame = frame.part(SharedString::from(line.clone()));
        }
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
        frame = self.with_words(frame, &shown);
        if !self.instead || self.is_taken_back() {
            return self.answers(frame, &permission.choices, cx);
        }
        let placeholder = permission.choices.iter().find(|choice| choice.answer == "instead").and_then(|choice| choice.placeholder.clone()).unwrap_or_default();
        self.words.update(cx, |field, _| field.set_placeholder(placeholder));
        let (busy, rests) = (self.answering.is_some(), self.rests());
        frame
            .part(TextInput::new(&self.words).selector(self.named("ask-instead")))
            .action(self.button("ask-instead-back", "Back").ghost().disabled(busy).on_click(cx.listener(|this, _, _, cx| this.close_instead(cx))))
            .action(self.button("ask-instead-send", "Send").primary().loading(busy).in_place().disabled(rests || self.words.read(cx).text().trim().is_empty()).on_click(cx.listener(|this, _, _, cx| this.submit_words(cx))))
    }

    /// A question, or several, all in sight: answers to pick, a line for the person's own words,
    /// or both.
    pub(super) fn question(&self, question: &Question, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let private = matches!(self.shown(), Some(Ask::Browser(_)));
        let several = question.questions.len() > 1;
        let shown = self.says();
        let mut frame = self.frame(&shown, window, cx);
        // (Its answers can be picked while its computer is away, but for one the press would send.)
        let one_press = !several && question.questions.first().is_some_and(|asked| !asked.multiple && !asked.options.is_empty());
        let (busy, rests) = (self.answering.is_some(), self.rests());
        let resting = busy || self.is_taken_back() || rests && one_press;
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
                        .disabled(resting)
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
                        AskOption::new(self.named(&other_id(at)), "Something Else…")
                            .number((at == current).then_some(n + 1))
                            .many(asked.multiple)
                            .quiet()
                            .disabled(busy || self.is_taken_back())
                            .on_click(cx.listener(move |this, _, window, cx| this.write_own(at, window, cx))),
                    );
                }
            }
            frame = if several || private { frame.asked(asked.question.clone(), body) } else { frame.part(body) };
        }
        let answered = question.questions.iter().filter(|asked| self.answered_question(&asked.key)).count();
        let (said, trouble) = self.with_trouble(frame);
        frame = if several && !private && !trouble { said.said(None, format!("{answered} of {} answered", question.questions.len())) } else if trouble { said } else { self.with_words(said, &shown) };
        if self.is_taken_back() { return self.closes(frame, cx); }
        if let Some(page) = self.page_button(cx) {
            frame = frame.aside(page.ghost().label_color(cx.theme().colors.text_muted));
        }
        let no = shown.no.unwrap_or_else(|| "Skip".into());
        let skipping = busy && self.pressed.as_deref() == Some("ask-dismiss");
        frame = frame.action(self.button("ask-dismiss", no).ghost().loading(skipping).in_place().disabled(rests || busy && !skipping).on_click(cx.listener(move |this, _, _, cx| {
            if this.presentation == presentation { this.dismiss(cx); }
        })));
        // One question with one answer is answered by the press on it.
        let again = self.tries_again("ask-answer");
        let yes = if again { "Try Again".into() } else { shown.yes.unwrap_or_else(|| "Answer".into()) };
        if again || !one_press || self.lines.get(&0).is_some_and(|line| line.open) {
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
    pub(super) fn other(&self, dismiss: bool, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let (mut frame, trouble) = self.with_trouble(self.frame(&self.says(), window, cx));
        if self.is_taken_back() { return self.closes(frame, cx); }
        if !trouble {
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
        self.button("ask-dismiss", "Don’t Answer").ghost().loading(busy).in_place().disabled(self.rests()).on_click(cx.listener(move |this, _, _, cx| {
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
