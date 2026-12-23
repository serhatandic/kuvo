//! Integration answers belong only to the live card. Never put them in unsent questions.
use super::*;
use kuvo_box::asks::{Decision, Input, Integration, IntegrationRequest, Kind, sign_in_address};
use kuvo_ui::{
    AskFact, AskFrame, Dropdown, ListRow, RowSpacing, TextInput,
    menu::{Menu, MenuEntry, PopoverMenu},
    small::Checkbox,
};
use serde_json::{Map, Value};

pub(super) enum Control {
    Editor { editor: Entity<TextField>, _changes: Subscription },
    Check(bool),
    Pick(Option<usize>),
}

impl Control {
    fn new(field: &Input, cx: &mut Context<AskCard>) -> Self {
        let initial = field.default.as_ref();
        match field.kind {
            Kind::Boolean => Self::Check(initial.and_then(Value::as_bool).unwrap_or(false)),
            Kind::Enum => Self::Pick(field.options.iter().position(|option| initial.and_then(Value::as_str) == Some(&option.value))),
            _ => {
                let editor = cx.new(|cx| {
                    let mut editor = TextField::new(cx).in_frame();
                    if field.format.as_deref() == Some("password") {
                        editor = editor.masked().without_history();
                    }
                    if let Some(value) = initial {
                        editor.set_text(value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string()), cx);
                    }
                    editor
                });
                let changes = cx.subscribe(&editor, |card, _, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed => cx.notify(),
                    TextFieldEvent::Cancel => card.fold(cx),
                    TextFieldEvent::Submit(_) => {}
                });
                Self::Editor { editor, _changes: changes }
            }
        }
    }

    pub(super) fn editor(&self) -> Option<&Entity<TextField>> {
        match self {
            Self::Editor { editor, .. } => Some(editor),
            _ => None,
        }
    }

    fn value(&self, field: &Input, cx: &App) -> Result<Option<Value>, String> {
        match self {
            Self::Editor { editor, .. } => field.entered(editor.read(cx).text()),
            Self::Check(checked) => Ok(Some(Value::Bool(*checked))),
            Self::Pick(Some(index)) => Ok(Some(Value::String(field.options[*index].value.clone()))),
            Self::Pick(None) if field.required => Err("Choose an option.".into()),
            Self::Pick(None) => Ok(None),
        }
    }

    fn row(&self, ask_id: &str, field: &Input, index: usize, error: Option<String>, cx: &mut Context<AskCard>) -> ListRow {
        let colors = cx.theme().colors.clone();
        let title = field.title.as_ref().unwrap_or(&field.key).clone();
        let id = SharedString::from(format!("integration-field-{index}"));
        let mut row = ListRow::new(
            ("integration-row", index),
            if matches!(self, Self::Check(_)) { String::new() } else { title.clone() },
        )
        .spacing(RowSpacing::Dense);
        if field.required {
            row = row.title_extra(div().text_ui(TypeSize::Caption).text_color(colors.text_muted).child("Required"));
        }
        if let Some(description) = &field.description {
            row = row.description(description.clone());
        }
        let card = cx.entity().downgrade();
        row = match self {
            Self::Editor { editor, .. } => row.below(TextInput::new(editor).selector(id).invalid(error.is_some())),
            Self::Check(checked) => row.start_slot(Checkbox::new(id, *checked).label(title).on_change(move |on, _, cx| {
                card.update(cx, |card, cx| {
                    if let Some(Control::Check(value)) = card.controls.get_mut(index) {
                        *value = on;
                        cx.notify();
                    }
                })
                .ok();
            })),
            Self::Pick(selected) => {
                let options = field.options.clone();
                let selected = *selected;
                let label = selected.map(|i| options[i].label.clone()).unwrap_or_default();
                let trigger = Dropdown::new(id, label).full_width();
                let ask = ask_id.to_owned();
                row.below(
                    PopoverMenu::new(("integration-menu", index), trigger, move |_, cx| {
                        cx.new(|cx| {
                            let mut menu = Menu::new(cx);
                            for (i, option) in options.iter().enumerate() {
                                let (card, ask, value) = (card.clone(), ask.clone(), option.value.clone());
                                let mut entry = MenuEntry::new(option.label.clone()).checked(selected == Some(i));
                                if let Some(words) = &option.description {
                                    entry = entry.description(words.clone());
                                }
                                menu = menu.entry(entry.on_select(move |_, cx| {
                                    card.update(cx, |card, cx| {
                                        if card.place.shown() == Some(ask.as_str())
                                            && let Some(IntegrationRequest::Form { fields }) = card.integration_request()
                                            && fields.get(index).and_then(|f| f.options.get(i)).is_some_and(|o| o.value == value)
                                            && let Some(Control::Pick(pick)) = card.controls.get_mut(index)
                                        {
                                            *pick = Some(i);
                                            cx.notify();
                                        }
                                    })
                                    .ok();
                                }));
                            }
                            menu
                        })
                    })
                    .fill(),
                )
            }
        };
        if let Some(error) = error {
            row = row.below(
                TextRow::wrapping(("integration-invalid", index), error)
                    .debug_selector(format!("integration-error-{index}"))
                    .text_size(TypeSize::Caption)
                    .text_color(colors.danger),
            );
        }
        row
    }
}

impl AskCard {
    pub(super) fn integration_request(&self) -> Option<&IntegrationRequest> {
        let Ask::Elicitation(ask) = self.shown()? else { return None };
        Some(&ask.request)
    }

    pub(super) fn integration_controls(&self, cx: &mut Context<Self>) -> Vec<Control> {
        let Some(IntegrationRequest::Form { fields }) = self.integration_request() else {
            return Vec::new();
        };
        fields.iter().map(|field| Control::new(field, cx)).collect()
    }

    fn accept(&mut self, id: &str, displayed_url: Option<&str>, cx: &mut Context<Self>) {
        if self.still() || self.place.shown() != Some(id) {
            return;
        }
        let answers = match self.integration_request() {
            Some(IntegrationRequest::Form { fields }) if displayed_url.is_none() => {
                let mut answers = Map::new();
                for (field, control) in fields.iter().zip(&self.controls) {
                    match control.value(field, cx) {
                        Ok(Some(value)) => {
                            answers.insert(field.key.clone(), value);
                        }
                        Ok(None) => {}
                        Err(_) => return,
                    }
                }
                Some(answers)
            }
            Some(IntegrationRequest::Url { url }) => {
                let Some(url) = sign_in_address(url) else { return };
                if displayed_url != Some(url.as_str()) {
                    return;
                }
                cx.open_url(&url);
                None
            }
            _ => return,
        };
        self.pressed = Some(if displayed_url.is_some() { "integration-open" } else { "integration-send" }.into());
        self.answer(
            Answer::Integration {
                answer: Decision::Accept,
                answers,
            },
            cx,
        );
    }

    pub(super) fn integration(&self, ask: &Integration, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let shown = self.says();
        let mut frame = self.frame(&shown, window, cx);
        let (busy, rests) = (self.answering.is_some(), self.rests());
        let mut ready = true;
        let (id, displayed_url) = match &ask.request {
            IntegrationRequest::Form { fields } => {
                // (Rows have their own room between them.)
                let mut rows = div().my(-space::S2);
                for (index, (field, control)) in fields.iter().zip(&self.controls).enumerate() {
                    let error = control.value(field, cx).err();
                    ready &= error.is_none();
                    rows = rows.child(control.row(&ask.id, field, index, error, cx));
                }
                if !fields.is_empty() {
                    frame = frame.part(rows);
                }
                ("integration-send", None)
            }
            IntegrationRequest::Url { url } => {
                let Some(url) = sign_in_address(url) else {
                    let (frame, trouble) = self.with_trouble(frame);
                    if self.is_taken_back() { return self.closes(frame, cx); }
                    let frame = if trouble { frame } else { frame.said(None, "This link isn’t one Kuvo opens.") };
                    return if ask.dismiss { frame.action(self.dont_answer(cx)) } else { frame };
                };
                let words = TextRow::wrapping("integration-url", url.clone()).debug_selector("integration-url").text_size(TypeSize::Small);
                frame = frame.part(AskFact::new(IconName::Globe, words));
                ("integration-open", Some(url))
            }
        };
        frame = self.with_words(frame, &shown);
        if self.is_taken_back() { return self.closes(frame, cx); }
        let no = shown.no.unwrap_or_else(|| "Don’t Send".into());
        let label = if id == "integration-send" && self.tries_again(id) { "Try Again".into() } else { shown.yes.unwrap_or_else(|| "Send".into()) };
        let declining = busy && self.pressed.as_deref() == Some("integration-decline");
        let presentation = self.presentation;
        let ask_id = ask.id.clone();
        frame
            .action(self.button("integration-decline", no).ghost().loading(declining).in_place().disabled(rests || busy && !declining).on_click(cx.listener(move |card, _, _, cx| {
                if card.presentation != presentation {
                    return;
                }
                card.pressed = Some("integration-decline".into());
                card.answer(Answer::Integration { answer: Decision::Decline, answers: None }, cx)
            })))
            .action(self.button(id, label).primary().loading(busy && !declining).in_place().disabled(rests || declining || !ready).on_click(cx.listener(move |card, _, _, cx| {
                if card.presentation == presentation {
                    card.accept(&ask_id, displayed_url.as_deref(), cx);
                }
            })))
    }
}
