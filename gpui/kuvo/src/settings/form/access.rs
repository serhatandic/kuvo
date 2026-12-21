//! Vault access is the same revisioned form as any other setting. Keep the picker
//! separate from the staged values so Back never leaves a grant behind.
use super::*;
use kuvo_ui::{
    AvatarFrame, AvatarSize, Dropdown, Empty, ListRow, Modal, ModalWidth, Notice, PickerItem, PickerList, RowSpacing,
    SearchField, Tone, small::Checkbox,
};

pub(super) struct Picker {
    search: Entity<TextField>,
    selected: Option<String>,
    mode: String,
    scroll: gpui::ScrollHandle,
    _events: Subscription,
}

/// Older computers can still include test data. Filter only the displayed copy,
/// leaving the opened values intact when the user edits another permission.
pub(super) fn legacy_fields(fields: &mut Vec<Field>) {
    fields.retain_mut(|field| {
        if field.id == "add-bot" {
            field
                .choices
                .retain(|choice| choice.id != "bot_fixture" && choice.title != "bot_fixture");
            return field.choices.len() > 1;
        }
        field.id != "bot-bot_fixture" && field.title != "bot_fixture"
    });
}

fn mark(field: &Field, cx: &App) -> AnyElement {
    if let Some(face) = &field.face {
        return crate::bot_face::bot_face(&face.bot, &face.look, AvatarSize::Medium.pixels());
    }
    let icon = match field.id.as_str() {
        "bots" => IconName::Bots,
        "everyone" => IconName::Globe,
        id if id.starts_with("bot-") => IconName::Bot,
        _ => IconName::Folder,
    };
    AvatarFrame::new(AvatarSize::Medium)
        .child(Icon::new(icon).size(IconSize::Large).color(cx.theme().colors.icon_on))
        .into_any_element()
}

impl FormSheet {
    pub(super) fn access_list(&self) -> bool {
        // Older computers send the segmented form with its own Add field and footer note.
        self.target.section == "vault" && self.target.action == "who" && self.form.access_title.is_some()
    }

    fn available(&self, field: &Field) -> bool {
        self.values.get(&field.id).is_some_and(|v| v == "no")
            && !is_locked(field)
            && field.choices.iter().any(|choice| choice.id != "no")
    }

    pub(super) fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.access_picker = None;
        self.wants_focus = true;
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search by name…"));
        let events = cx.subscribe(&search, |this, _, event, cx| match event {
            TextFieldEvent::Changed => {
                if let Some(picker) = &mut this.access_picker {
                    picker.selected = None;
                    picker.scroll.scroll_to_item(0);
                }
                cx.notify();
            }
            TextFieldEvent::Cancel => this.back_to_list(cx),
            TextFieldEvent::Submit(_) => this.accept_recipient(cx),
        });
        window.focus(&search.focus_handle(cx), cx);
        self.access_picker = Some(Picker {
            search,
            selected: None,
            mode: "ask".into(),
            scroll: gpui::ScrollHandle::new(),
            _events: events,
        });
        cx.notify();
    }

    fn accept_recipient(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = &self.access_picker else {
            return;
        };
        let Some(id) = picker.selected.clone() else {
            return;
        };
        let mode = picker.mode.clone();
        if !self
            .form
            .fields
            .iter()
            .any(|f| f.id == id && self.available(f) && f.choices.iter().any(|c| c.id == mode))
        {
            return;
        }
        self.back_to_list(cx);
        self.pick(&id, Value::String(mode), cx);
    }

    fn mode_menu(&self, field: &Field, value: &str, adding: bool, cx: &mut Context<Self>) -> AnyElement {
        let choices: Vec<_> = field
            .choices
            .iter()
            .filter(|choice| !adding || choice.id != "no")
            .cloned()
            .collect();
        let selected = choices.iter().find(|choice| choice.id == value);
        let id = field.id.clone();
        let trigger = Dropdown::new(
            format!("access-mode-{id}"),
            selected.map_or("Unavailable".to_owned(), |c| c.title.clone()),
        )
        .chip()
        .min_width(px(150.))
        .tab_stop();
        if is_locked(field) || self.sending || choices.len() < 2 {
            return trigger.disabled(true).into_any_element();
        }
        let value = value.to_owned();
        let this = cx.entity().downgrade();
        // The computer describes what will still apply after removing this choice.
        let fallback = self.words_for(&id).into_iter().next().map(|line| line.words);
        PopoverMenu::new(
            SharedString::from(format!("access-choices-{id}")),
            trigger,
            move |_, cx| {
                cx.new(|cx| {
                    let mut menu = Menu::new(cx).width(px(250.));
                    for choice in &choices {
                        let (this, id, pick) = (this.clone(), id.clone(), choice.id.clone());
                        let mut entry = MenuEntry::new(choice.title.clone()).checked(choice.id == value);
                        if pick == "no" {
                            menu = menu.separator();
                            if let Some(line) = &fallback {
                                entry = entry.description(line.clone());
                            }
                        }
                        menu = menu.entry(entry.on_select(move |_, cx| {
                            this.update(cx, |this, cx| {
                                if adding {
                                    if let Some(picker) = &mut this.access_picker {
                                        picker.mode = pick.clone();
                                        cx.notify();
                                    }
                                } else {
                                    this.pick(&id, Value::String(pick.clone()), cx);
                                }
                            })
                            .ok();
                        }));
                    }
                    menu
                })
            },
        )
        .align_right()
        .into_any_element()
    }

    fn picker_page(&self, modal: Modal, picker: &Picker, cx: &mut Context<Self>) -> Modal {
        let query = picker.search.read(cx).text().trim().to_lowercase();
        let mut items = Vec::new();
        let mut selected = None;
        let mut ids = Vec::new();
        let mut last_header = "";
        for field in self
            .form
            .fields
            .iter()
            .filter(|f| self.available(f) && f.title.to_lowercase().contains(&query))
        {
            let id = field.id.clone();
            let header = match id.as_str() {
                "bots" | "everyone" => "Groups",
                id if id.starts_with("bot-") => "Bots",
                _ => "Projects",
            };
            ids.push(id.clone());
            let checked = picker.selected.as_ref() == Some(&id);
            if checked {
                selected = Some(field);
            }
            let mut item = PickerItem::new(format!("access-pick-{id}"), field.title.clone())
                .leading(mark(field, cx))
                .checked(checked)
                .highlighted(checked)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(picker) = &mut this.access_picker {
                        picker.selected = Some(id.clone());
                        picker.mode = "ask".into();
                        cx.notify();
                    }
                }));
            if header != last_header {
                item = item.header(header);
                last_header = header;
            }
            if let Some(line) = &field.line {
                item = item.detail(line.clone());
            }
            items.push(item);
        }
        let can_add = selected.is_some_and(|f| f.choices.iter().any(|c| c.id == picker.mode));
        let mut list = PickerList::new("access-picker")
            .inline()
            .w_full()
            .max_height(px(310.))
            .track_scroll(&picker.scroll)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let Some(picker) = &mut this.access_picker else {
                    return;
                };
                if ids.is_empty() {
                    return;
                }
                let at = ids.iter().position(|id| Some(id) == picker.selected.as_ref());
                let next = match event.keystroke.key.as_str() {
                    "down" => at.map_or(0, |i| (i + 1) % ids.len()),
                    "up" => (at.unwrap_or(0) + ids.len() - 1) % ids.len(),
                    _ => return,
                };
                picker.scroll.scroll_to_item(next);
                picker.selected = Some(ids[next].clone());
                picker.mode = "ask".into();
                cx.stop_propagation();
                cx.notify();
            }))
            .items(items)
            .search(SearchField::new("access-search", &picker.search));
        if last_header.is_empty() {
            list = list.empty("No matches");
        }
        modal
            .child(list)
            .when_some(selected, |modal, f| {
                modal.footer_start(self.mode_menu(f, &picker.mode, true, cx))
            })
            .button(Button::new("access-back", "Back").on_click(cx.listener(|this, _, _, cx| this.back_to_list(cx))))
            .button(
                Button::new("access-accept", "Add")
                    .primary()
                    .disabled(!can_add)
                    .on_click(cx.listener(|this, _, _, cx| this.accept_recipient(cx))),
            )
    }

    pub(super) fn access_modal(&self, modal: Modal, window: &Window, cx: &mut Context<Self>) -> Modal {
        let c = &cx.theme().colors;
        let bounds = window.viewport_size();
        let title = self
            .access_picker
            .as_ref()
            .and(self.form.access_title.as_ref())
            .unwrap_or(&self.form.title);
        let mut modal = modal
            .width(ModalWidth::Wide)
            .max_w(bounds.width - space::S8)
            .max_h((bounds.height - space::S8).min(px(680.)))
            .head(
                AvatarFrame::new(AvatarSize::Card)
                    .edge()
                    .child(Icon::new(IconName::Key).size(IconSize::Card).color(c.icon_on)),
            )
            .title_element(
                div()
                    .text_role(kuvo_ui::TextRole::PaneTitle)
                    .line_clamp(2)
                    .child(title.clone()),
            )
            .title_selector("settings-form-title");
        if let Some(picker) = &self.access_picker {
            return self.picker_page(modal, picker, cx);
        }
        let paused = self.values.get("paused").is_some_and(|v| v == true);
        if let Some(field) = self.form.fields.iter().find(|field| field.id == "paused") {
            if paused {
                let title = if field.value.as_ref().is_some_and(|v| v == true) {
                    "Agent access is paused"
                } else {
                    "Access will pause when you save"
                };
                modal =
                    modal.child(Notice::inline("access-paused", Tone::Warning, title).detail_opt(field.line.clone()));
            }
            let this = cx.entity().downgrade();
            modal = modal.footer_start(
                Checkbox::new("access-pause", paused)
                    .label(field.title.clone())
                    .disabled(self.sending || is_locked(field))
                    .on_change(move |on, _, cx| {
                        this.update(cx, |this, cx| this.pick("paused", json!(on), cx)).ok();
                    }),
            );
        }
        let mut rows = Vec::new();
        let mut can_add = false;
        let mut has_project = false;
        let mut reason = None;
        for field in self.form.fields.iter().filter(|f| f.kind == FieldKind::Choice) {
            let mode = self.values.get(&field.id).and_then(Value::as_str).unwrap_or_default();
            if mode == "no" {
                can_add |= self.available(field);
                // A project removed in this sheet can be put back until Save.
                has_project |= field.id.starts_with("project-");
                reason = reason.or_else(|| why_of(field));
                continue;
            }
            let mut row = ListRow::new(
                SharedString::from(format!("access-row-{}", field.id)),
                field.title.clone(),
            )
            .spacing(RowSpacing::Dense)
            .start_slot(mark(field, cx))
            .end_slot(self.mode_menu(field, mode, false, cx));
            let details = field.line.iter().cloned().chain(why_of(field)).collect::<Vec<_>>();
            if !details.is_empty() {
                row = row.description(details.join(" · "));
            }
            rows.push(row);
        }
        let heading = if paused {
            "When you resume access"
        } else {
            "Access to this item"
        };
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(space::S2)
            .child(div().text_ui(TypeSize::Body).medium().child(heading))
            .when(can_add, |d| {
                d.child(
                    Button::new("access-add", if has_project { "Add…" } else { "Add a bot or group…" })
                        .icon(IconName::Plus)
                        .size(ButtonSize::Row)
                        .disabled(self.sending)
                        .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx))),
                )
            });
        let count = rows.len();
        let body = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(title)
            .when(count == 0, |d| {
                d.child(Empty::new("access-empty", "Only you can use this item.").boxed())
            })
            .child(
                div().flex().flex_col().children(
                    rows.into_iter()
                        .enumerate()
                        .map(|(i, row)| row.in_card(i == 0, i + 1 == count)),
                ),
            )
            .when_some(reason, |d, why| d.child(Empty::new("access-reason", why).reason()));
        modal.child(body)
    }
}
