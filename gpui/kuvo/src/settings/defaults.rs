//! A model Kuvo uses where nobody picks one, and how hard it thinks, as one choice: the picker has
//! both. Each still changes by its own row, at that row's revision, including while the picker stays
//! open.
use super::{Reading, SettingsView, rows::{Act, At, Block, Control}};
use crate::model_picker::{ModelPicker, SessionDefaults};
use gpui::{Context, Entity};
use kuvo_box::settings_pages::{Can, Row};
use std::rc::Rc;

/// Each model's row, and the row of how hard it thinks.
const LEVELS: [(&str, &str); 3] = [("new-model", "thinking"), ("subagent-model", "subagent-thinking"), ("suggestion-model", "suggestion-thinking")];

/// The row of how hard the model of `at` thinks.
pub(super) fn level_of(at: &At) -> Option<&'static str> {
    LEVELS.iter().find(|(model, _)| *model == at.row).map(|(_, level)| *level)
}

/// How hard it thinks is said and picked in the model's own control.
pub(super) fn combine(blocks: &mut [Block]) {
    for block in blocks {
        let Block::Group(_, _, rows) = block else { continue };
        for (model, level) in LEVELS {
            let is = |key: &str, id: &str| key.strip_prefix("row-") == Some(id);
            if rows.iter().any(|row| is(&row.key, model) && matches!(row.control, Control::ModelChoice { .. })) {
                rows.retain(|row| !is(&row.key, level));
            }
        }
    }
}

impl SettingsView {
    fn default_row(&self, section: &str, id: &str) -> Option<&Row> {
        let Reading::Ready(page) = self.pages.get(section)? else { return None };
        page.row(id)
    }

    /// Picks the choice `value` of a model's row.
    pub(super) fn pick_choice(&mut self, at: &At, value: &str, cx: &mut Context<Self>) {
        if level_of(at).is_some() {
            self.pick_default(&at.section, &at.row, value, cx);
        } else if at.original.as_ref().and_then(serde_json::Value::as_str) != Some(value) {
            self.act(Act::Change { at: at.clone(), value: serde_json::json!(value), asked: false }, cx);
        }
    }

    fn pick_default(&mut self, section: &str, id: &str, value: &str, cx: &mut Context<Self>) {
        let Some(row) = self.default_row(section, id) else { return };
        if row.can != Some(Can::Yes) || row.words() == Some(value) { return }
        self.act(Act::Change { at: At::of(section, row), value: serde_json::json!(value), asked: false }, cx);
    }

    /// How hard it thinks, while a model that has levels is picked.
    fn picker_defaults(&self, section: &str, level: &str) -> Option<SessionDefaults> {
        let thinking = self.default_row(section, level)?;
        Some(SessionDefaults {
            levels: thinking.choices.iter().map(|choice| (choice.id.clone(), choice.title.clone())).collect(),
            thinking: thinking.words()?.to_owned(),
        })
    }
}

/// The levels of `level`'s row beside the models of `section`, once a model that has some is picked.
pub(super) fn with_thinking(mut picker: ModelPicker, section: String, level: &'static str, view: Entity<SettingsView>, cx: &mut Context<ModelPicker>) -> ModelPicker {
    let Some(defaults) = view.read(cx).picker_defaults(&section, level) else { return picker };
    picker.set_defaults(defaults);
    let read = section.clone();
    cx.observe(&view, move |picker, view, cx| {
        let view = view.read(cx);
        // (Another model picked meanwhile may have none.)
        if matches!(view.pages.get(&read), Some(Reading::Ready(_))) {
            let none = || SessionDefaults { levels: Vec::new(), thinking: String::new() };
            picker.set_defaults(view.picker_defaults(&read, level).unwrap_or_else(none));
            cx.notify();
        }
    }).detach();
    let view = view.downgrade();
    picker.reasoning(Some(Rc::new(move |picked, _, cx| {
        if let Some(picked) = picked {
            view.update(cx, |this, cx| this.pick_default(&section, level, &picked, cx)).ok();
        }
    })), false)
}
