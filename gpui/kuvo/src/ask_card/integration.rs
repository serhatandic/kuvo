//! Integration answers belong only to the live card. Never put them in unsent questions.
use super::*;
use kuvo_box::asks::{Decision, Input, Integration, IntegrationRequest, Kind, sign_in_address};
use kuvo_ui::{
    Dropdown, ListRow, RowSpacing, TextInput,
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
                let changes = cx.subscribe(&editor, |_, _, event: &TextFieldEvent, cx| {
                    if matches!(event, TextFieldEvent::Changed) {
                        cx.notify();
                    }
                });
                Self::Editor { editor, _changes: changes }
            }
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

    fn accept(&mut self, id: &str, displayed_url: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.answering.is_some() || self.place.shown() != Some(id) {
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
        // Focus survives the editors being dropped, so the conversation
        // can hand the keyboard back to the composer after the reply.
        window.focus(&self.focus, cx);
        self.answer(
            Answer::Integration {
                answer: Decision::Accept,
                answers,
            },
            cx,
        );
    }

    pub(super) fn integration(&self, ask: &Integration, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let mut parts = vec![
            self.header(IconName::Question, ask.title.clone().into(), ask.dismiss, cx),
            TextRow::wrapping("integration-message", ask.message.clone())
                .text_size(TypeSize::Small)
                .text_color(c.text_muted)
                .into_any_element(),
        ];
        let busy = self.answering.is_some();
        let mut disabled = busy;
        let mut actions = div().flex().items_center().justify_end().gap(space::S2);
        let (id, label, displayed_url) = match &ask.request {
            IntegrationRequest::Form { fields } => {
                if !fields.is_empty() {
                    let mut rows = div().id("integration-fields").max_h(window.viewport_size().height * 0.6).overflow_y_scroll();
                    for (index, (field, control)) in fields.iter().zip(&self.controls).enumerate() {
                        let error = control.value(field, cx).err();
                        disabled |= error.is_some();
                        rows = rows.child(control.row(&ask.id, field, index, error, cx));
                    }
                    parts.push(rows.into_any_element());
                }
                ("integration-send", "Send Answer", None)
            }
            IntegrationRequest::Url { url } => {
                let Some(url) = sign_in_address(url) else { return parts };
                actions = actions.child(
                    div().min_w_0().flex_1().child(
                        TextRow::wrapping("integration-url", url.clone())
                            .debug_selector("integration-url")
                            .text_color(c.accent_text),
                    ),
                );
                ("integration-open", "Open Link", Some(url))
            }
        };
        let presentation = self.presentation;
        let ask_id = ask.id.clone();
        parts.push(
            actions
                .child(
                    Button::new("integration-decline", "Decline")
                        .outlined()
                        .size(ButtonSize::Small)
                        .disabled(busy)
                        .on_click(cx.listener(move |card, _, window, cx| {
                            if card.presentation != presentation {
                                return;
                            }
                            window.focus(&card.focus, cx);
                            card.answer(
                                Answer::Integration {
                                    answer: Decision::Decline,
                                    answers: None,
                                },
                                cx,
                            )
                        })),
                )
                .child(
                    Button::new(id, label)
                        .primary()
                        .size(ButtonSize::Small)
                        .disabled(disabled)
                        .on_click(cx.listener(move |card, _, window, cx| {
                            if card.presentation == presentation {
                                card.accept(&ask_id, displayed_url.as_deref(), window, cx);
                            }
                        })),
                )
                .into_any_element(),
        );
        parts
    }
}
