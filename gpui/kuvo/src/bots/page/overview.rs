use super::*;
use crate::bots::overview::Tab;
use kuvo_box::bots::PageRow;
use kuvo_box::wakes::Cancel;

impl BotsView {
    pub(super) fn head(&mut self, bot: &Bot, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let offline = self.read_only();
        let status = self
            .snapshot()
            .and_then(|p| if offline { p.old_status.clone() } else { p.status.clone() });
        let model = self.setting_rows(bot).remove(0);
        let key = if self.overview.tab == Tab::Settings {
            "bot-header-model"
        } else {
            "bot-model"
        };
        let control = self.control(key, model.control, None, cx);
        let tabs = kuvo_ui::UnderlineTabs::new("bot-tabs").on_rule().tabs(
            [
                (Tab::Work, "bot-tab-work", "Work"),
                (Tab::Job, "bot-tab-job", "Job"),
                (Tab::Memory, "bot-tab-memory", "Memory"),
                (Tab::Settings, "bot-tab-settings", "Settings"),
            ]
            .into_iter()
            .map(|(tab, id, label)| {
                kuvo_ui::Tab::new(id, label)
                    .selected(self.overview.tab == tab)
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_tab(tab, cx)))
            }),
        );
        let face = space::S8 + space::S6;
        let selector = if self.owner().is_some() {
            format!("elsewhere-head-{}", bot.id)
        } else {
            "bot-head".to_string()
        };
        div()
            .debug_selector(move || selector)
            .pt(space::S8)
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space::S4)
                    .child(div().flex_none().size(face).child(profile_face(&bot.id, &bot.look, face)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S2)
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_ui(TypeSize::Title)
                                            .medium()
                                            .child(bot.name.clone()),
                                    )
                                    .child(Icon::new(IconName::Computer).size(IconSize::Nav).color(c.icon))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_ui(TypeSize::Small)
                                            .text_color(c.text_muted)
                                            .child(self.computer(bot)),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_ui(TypeSize::Body)
                                    .text_color(c.text_muted)
                                    .child(bot.job.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(space::S2)
                                    .children(status.map(|s| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(s)))
                                    .child(control),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(
                                Button::new("bot-chat", "Open Chat")
                                    .icon(IconName::Message)
                                    .on_click(cx.listener(|this, _, _, cx| this.act(Act::Chat, cx))),
                            )
                            .child(
                                Button::new("bot-edit-profile", "Edit Profile")
                                    .ghost()
                                    .icon(IconName::Pencil)
                                    .disabled(offline)
                                    .on_click(cx.listener(|this, _, _, cx| this.pick_tab(Tab::Settings, cx))),
                            ),
                    ),
            )
            .children(self.move_status(&bot.id, cx))
            .child(tabs)
            .into_any_element()
    }

    pub(super) fn heading(&self, id: String, title: String, note: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let mut header = ListHeader::new(SharedString::from(format!("bot-section-{id}")), title).meta(note.unwrap_or_default());
        if let Some(section) = self.snapshot().and_then(|p| p.sections.iter().find(|s| s.id == id))
            && !section.rows.is_empty()
            && (section.note.is_none() || id == "sources")
            && id != "sessions"
        {
            header = header.count(section.rows.len().to_string());
        }
        if id == "sources"
            && let Some(picker) = self.snapshot().and_then(|p| p.sections.iter().find(|s| s.id == "choices"))
        {
            let choices = picker
                .rows
                .iter()
                .map(|row| (row.title.clone(), row.detail.clone(), Act::Source(row.clone()), false))
                .collect();
            let trigger = Button::new("bot-add-source", picker.title.clone())
                .icon(IconName::Plus)
                .size(ButtonSize::Small)
                .disabled(self.read_only() || picker.rows.is_empty());
            if let Some(note) = &picker.note {
                header = header.meta(note.clone());
            }
            header = header.end_slot(
                self.menu_popover("bot-source-menu".into(), trigger, choices, false, cx)
                    .align_right(),
            );
        }
        header.into_any_element()
    }

    pub(super) fn work_row(&self, row: PageRow, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let offline = self.read_only();
        let id = format!("work-{}", row.id);
        let mark_id = format!("work-{}-{}", row.kind, row.id);
        let mark = match row.kind.as_str() {
            "working" if !offline => {
                spinner(SharedString::from(format!("spin-{id}")), IconSize::Nav, c.text_muted).into_any_element()
            }
            "asking" if !offline => status_dot(c.accent).into_any_element(),
            "source" => {
                let look = self
                    .bots()
                    .and_then(|bots| bots.bots.iter().find(|b| b.id == row.id))
                    .map(|b| &b.look)
                    .or_else(|| self.listed_there(&row.id).and_then(|bot| bot.look.as_ref()));
                face_or_blank(&row.id, look, space::S5)
            }
            kind => Icon::new(match kind {
                "finished" => IconName::Check,
                "failed" => IconName::Warning,
                "wake" => IconName::Alarm,
                "watch" => IconName::Eye,
                "item" => IconName::List,
                _ => IconName::Clock,
            })
            .color(c.icon)
            .into_any_element(),
        };
        let detail = if offline {
            row.old.clone().unwrap_or_else(|| row.detail.clone())
        } else {
            row.detail.clone()
        };
        let mut end = div()
            .flex()
            .gap(space::S3)
            .items_center()
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted);
        if !offline || row.kind == "item" {
            end = end.child(row.meta.clone())
        }
        let opens = matches!(row.action.as_deref(), Some("item" | "session"));
        if let Some(label) = row.label.clone() {
            let confirm = match &self.overview.confirm {
                Some(Cancel::Watch(token)) if row.kind == "watch" => row.action.as_ref() == Some(token),
                Some(Cancel::Wake(token)) if row.kind == "wake" => row.action.as_ref() == Some(token),
                _ => false,
            };
            if confirm {
                end = end.child(
                    Button::new("bot-keep", "Keep")
                        .ghost()
                        .size(ButtonSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.overview.confirm = None;
                            cx.notify()
                        })),
                );
            }
            let action = row.clone();
            end = end.child(
                Button::new(
                    SharedString::from(format!("action-{id}")),
                    if confirm { "Cancel for sure".into() } else { label },
                )
                .size(ButtonSize::Small)
                .disabled(offline || self.is_busy("work"))
                .on_click(cx.listener(move |this, _, _, cx| this.page_action(action.clone(), cx))),
            );
        }
        ListRow::new(SharedString::from(id.clone()), row.title.clone())
            .selector(id)
            .in_card(first, last)
            .spacing(RowSpacing::Dense)
            .start_slot(
                div()
                    .debug_selector(move || mark_id)
                    .size(space::S5)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .when(!detail.is_empty(), |r| r.description(detail))
            .end_slot(end)
            .when(opens, |r| {
                r.tab_stop()
                    .opens(cx.listener(move |this, _, _, cx| this.page_action(row.clone(), cx)))
            })
            .into_any_element()
    }

    pub(super) fn prose(&self, memory: bool, text: String, cx: &mut Context<Self>) -> AnyElement {
        let (id, title) = if memory {
            ("bot-memory", "Memory")
        } else {
            ("bot-job", "Job")
        };
        let button = if memory {
            Button::new("bot-open-memory", "Open Memory")
                .icon(IconName::External)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.overview.memory = true;
                    this.wants_focus = Some(this.sheet_focus.clone());
                    cx.notify();
                }))
        } else {
            Button::new("bot-edit-job", "Edit Job")
                .icon(IconName::Pencil)
                .disabled(self.read_only())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pick_tab(Tab::Settings, cx);
                    this.wants_focus = Some(this.details.focus_handle(cx));
                }))
        };
        kuvo_ui::Card::new()
            .header(ListHeader::new(id, title).end_slot(button.size(ButtonSize::Small)))
            .child(kuvo_ui::markdown::Markdown::new("bot-prose", &text).wrap_code())
            .into_any_element()
    }

    pub(super) fn memory_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.overview.memory {
            return None;
        }
        let file = self.snapshot()?.sections.iter().find(|s| s.id == "memory")?.rows.first()?;
        let card = kuvo_ui::Modal::new("bot-memory-sheet")
            .debug_selector(|| "bot-memory-sheet".into())
            .occlude()
            .track_focus(&self.sheet_focus)
            .w_full()
            .max_h_full()
            .title(file.title.clone())
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.overview.memory = false;
                    cx.notify()
                }
            }))
            .child(
                div()
                    .id("memory-scroll")
                    .overflow_y_scroll()
                    .text_ui(TypeSize::Body)
                    .child(file.detail.clone()),
            )
            .button(Button::new("memory-close", "Close").on_click(cx.listener(|this, _, _, cx| {
                this.overview.memory = false;
                cx.notify()
            })));
        Some(crate::overlay::sheet(
            "memory-overlay",
            div().max_w(px(PAGE_WIDTH)).w_full().max_h_full().child(card),
            crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.overview.memory = false;
                cx.notify()
            }),
            cx,
        ))
    }
}
