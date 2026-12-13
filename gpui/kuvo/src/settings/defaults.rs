//! Draw the computer's existing choices together. Changes still go to each
//! row with its own revision, including when the picker stays open.
use super::{Reading, SettingsView, rows::{Act, At, Block, Control}};
use crate::model_picker::{ChipWords, ModelPicker, Permissions, SessionDefaults};
use gpui::{AnyElement, AppContext as _, Context, Entity, IntoElement, WeakEntity, Window, px};
use kuvo_box::{approval::{Approval, Choice, Shown}, settings_pages::{Can, Row}, typed::ModelRef};
use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu};
use std::{rc::Rc, sync::Arc};

pub(super) fn combine(blocks: &mut Vec<Block>, saving: bool, fresh: bool) {
    let Some(models) = blocks.iter().position(|block| matches!(block, Block::Group(_, _, rows) if rows.iter().any(|row| row.key == "row-new-model" && matches!(row.control, Control::ModelChoice { .. })))) else { return };
    let Some(sessions) = blocks.iter().position(|block| matches!(block, Block::Group(_, _, rows) if rows.iter().any(|row| row.key == "row-agent") && rows.iter().any(|row| row.key == "row-thinking"))) else { return };
    let Block::Group(title, _, rows) = &mut blocks[models] else { return };
    let mut model = rows.remove(rows.iter().position(|row| row.key == "row-new-model").unwrap());
    *title = "Session Titles and Subagents".into();
    let Block::Group(_, note, rows) = &mut blocks[sessions] else { return };
    model.title = "Fallback model".into();
    model.detail.clear();
    if !fresh {
        *note = "Can’t confirm which model will start until this computer responds.".into();
    } else if saving {
        *note = "Checking which model will start…".into();
    } else if !rows.iter().any(|row| row.key == "row-default-mode") && note.contains("in Models") {
        *note = "If you don’t pick a model, Kuvo tries the selected account’s first available model, then the fallback.".into();
    }
    rows.retain(|row| !matches!(row.key.as_str(), "row-agent" | "row-thinking" | "row-default-mode"));
    rows.insert(0, model);
    let words = std::mem::take(note);
    let group = blocks.remove(sessions);
    let at = models.min(sessions);
    blocks.insert(at, group);
    if !words.is_empty() {
        blocks.insert(at + 1, Block::Note { key: "session-start".into(), words, busy: false, warning: false });
    }
}

fn approval(row: &Row) -> Option<Shown> {
    let approval = Approval::from(row.words()?.to_owned());
    let options = row.choices.iter().map(|choice| Choice {
        approval: Approval::from(choice.id.clone()), title: choice.title.clone(),
        detail: choice.line.clone().unwrap_or_default(), unavailable: None, held: None,
    }).collect();
    Some(Shown { effective: approval.clone(), approval, options, held: None, parent: None })
}

impl SettingsView {
    fn default_row(&self, id: &str) -> Option<&Row> {
        let section = if id == "new-model" { "models" } else { "new-sessions" };
        let Reading::Ready(page) = self.pages.get(section)? else { return None };
        page.row(id)
    }

    fn pick_default(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        let Some(row) = self.default_row(id) else { return };
        if row.can != Some(Can::Yes) || row.words() == Some(value) { return }
        let section = if id == "new-model" { "models" } else { "new-sessions" };
        self.act(Act::Change { at: At::of(section, row), value: serde_json::json!(value), asked: false }, cx);
    }

    fn picker_defaults(&self, view: WeakEntity<Self>) -> Option<SessionDefaults> {
        let thinking = self.default_row("thinking")?;
        let agent = self.default_row("agent")?;
        let label = format!("Agent · {}", agent.chosen()?.title);
        let enabled = agent.can == Some(Can::Yes);
        let choices = agent.choices.clone();
        let chosen = agent.words()?.to_owned();
        Some(SessionDefaults {
            levels: thinking.choices.iter().map(|choice| (choice.id.clone(), choice.title.clone())).collect(),
            thinking: thinking.words()?.to_owned(),
            agent: Rc::new(move |handle| {
                let trigger = kuvo_ui::Dropdown::new("row-agent-menu", label.clone()).disabled(!enabled).max_width(px(280.));
                if !enabled { return trigger.into_any_element() }
                let (view, choices, chosen) = (view.clone(), choices.clone(), chosen.clone());
                PopoverMenu::new("row-agent-popover", trigger, move |_, cx| {
                    cx.new(|cx| {
                        let mut menu = Menu::new(cx).width(px(240.)).check_at_end();
                        for choice in &choices {
                            let (view, id) = (view.clone(), choice.id.clone());
                            let mut entry = MenuEntry::new(choice.title.clone()).checked(id == chosen);
                            if let Some(mark) = &choice.mark { entry = entry.mark(mark.clone()); }
                            menu = menu.entry(entry.on_select(move |_, cx| {
                                view.update(cx, |this, cx| this.pick_default("agent", &id, cx)).ok();
                            }));
                        }
                        menu
                    })
                }).above().with_handle(handle).into_any_element()
            }),
        })
    }

    pub(super) fn session_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chosen = self.default_row("new-model")?.chosen()?;
        let thinking = self.default_row("thinking")?.chosen()?;
        let words = ChipWords {
            provider: chosen.model.as_ref().map(|model| model.provider_id.clone()),
            name: chosen.title.clone(),
            effort: Some(thinking.title.clone()),
            approval: self.default_row("default-mode").and_then(approval),
            ..Default::default()
        };
        let view = cx.entity().downgrade();
        Some(crate::model_picker::session_button(words, move |window, cx| {
            view.update(cx, |this, cx| this.session_picker(window, cx)).expect("its view opens its picker")
        }, cx))
    }

    fn session_picker(&self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ModelPicker> {
        let row = self.default_row("new-model").unwrap();
        let catalog = super::form::choice_catalog(&row.choices, row.words().unwrap_or_default());
        let current = row.chosen().and_then(|choice| choice.model.clone()).map(|model| ModelRef { provider_id: model.provider_id, id: model.id, variant: None });
        let view = cx.entity();
        let model_view = view.downgrade();
        let effort_view = view.downgrade();
        let defaults = self.picker_defaults(view.downgrade()).unwrap();
        let permissions = self.default_row("default-mode").and_then(approval).map(|shown| {
            let view = view.downgrade();
            Permissions { shown, pick: Rc::new(move |mode, _, cx| {
                view.update(cx, |this, cx| this.pick_default("default-mode", mode.name(), cx)).ok();
            }) }
        });
        cx.new(|cx| {
            let mut picker = ModelPicker::new(Arc::new(catalog), None, current, None,
                Rc::new(move |picked, _, cx| {
                    model_view.update(cx, |this, cx| {
                        let Some(row) = this.default_row("new-model") else { return };
                        let choice = row.choices.iter().find(|choice| match (&choice.model, &picked) {
                            (Some(model), Some(picked)) => model.provider_id == picked.provider_id && model.id == picked.id,
                            (None, None) => true,
                            _ => false,
                        });
                        if let Some(id) = choice.map(|choice| choice.id.clone()) {
                            this.pick_default("new-model", &id, cx);
                        }
                    }).ok();
                }), window, cx)
                .reasoning(Some(Rc::new(move |level, _, cx| {
                    if let Some(level) = level {
                        effort_view.update(cx, |this, cx| this.pick_default("thinking", &level, cx)).ok();
                    }
                })), false)
                .permissions(permissions);
            picker.set_defaults(defaults);
            cx.observe(&view, |picker, view, cx| {
                if let Some(defaults) = view.read(cx).picker_defaults(view.downgrade()) {
                    picker.set_defaults(defaults);
                    cx.notify();
                }
            }).detach();
            picker
        })
    }
}
