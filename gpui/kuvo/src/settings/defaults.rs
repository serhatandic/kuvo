//! The model new sessions start with and how hard it thinks, as one choice: the picker has both. Each
//! still changes by its own row, at that row's revision, including while the picker stays open.
use super::{Reading, SettingsView, rows::{Act, At, Block, Control}};
use crate::model_picker::{ChipWords, ModelPicker, SessionDefaults};
use gpui::{Context, Entity};
use kuvo_box::settings_pages::{Can, Row};
use std::rc::Rc;

const SECTION: &str = "new-sessions";
/// The level that's the model's own.
const AUTOMATIC: &str = "automatic";

/// How hard it thinks is said and picked in the model's own control.
pub(super) fn combine(blocks: &mut [Block]) {
    for block in blocks {
        if let Block::Group(_, _, rows) = block && rows.iter().any(|row| row.key == "row-new-model" && matches!(row.control, Control::ModelChoice { .. })) {
            rows.retain(|row| row.key != "row-thinking");
        }
    }
}

impl SettingsView {
    fn default_row(&self, id: &str) -> Option<&Row> {
        let Reading::Ready(page) = self.pages.get(SECTION)? else { return None };
        page.row(id)
    }

    pub(super) fn pick_default(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        let Some(row) = self.default_row(id) else { return };
        if row.can != Some(Can::Yes) || row.words() == Some(value) { return }
        self.act(Act::Change { at: At::of(SECTION, row), value: serde_json::json!(value), asked: false }, cx);
    }

    /// How hard it thinks, while a model is picked (the one used last thinks as it did).
    fn picker_defaults(&self) -> Option<SessionDefaults> {
        let thinking = self.default_row("thinking")?;
        Some(SessionDefaults {
            levels: thinking.choices.iter().map(|choice| (choice.id.clone(), choice.title.clone())).collect(),
            thinking: thinking.words()?.to_owned(),
        })
    }

    pub(super) fn session_chip(&self) -> Option<ChipWords> {
        let chosen = self.default_row("new-model")?.chosen()?;
        let thinking = self.default_row("thinking")?.chosen()?;
        Some(ChipWords {
            provider: chosen.model.as_ref().map(|model| model.provider_id.clone()),
            name: chosen.title.clone(),
            effort: Some(thinking).filter(|level| level.id != AUTOMATIC).map(|level| level.title.clone()),
            ..Default::default()
        })
    }
}

/// Only the model for new sessions has a level beside it, once one is picked.
pub(super) fn with_thinking(mut picker: ModelPicker, view: Entity<SettingsView>, cx: &mut Context<ModelPicker>) -> ModelPicker {
    let Some(defaults) = view.read(cx).picker_defaults() else { return picker };
    picker.set_defaults(defaults);
    cx.observe(&view, |picker, view, cx| {
        if let Some(defaults) = view.read(cx).picker_defaults() {
            picker.set_defaults(defaults);
            cx.notify();
        }
    }).detach();
    let view = view.downgrade();
    picker.reasoning(Some(Rc::new(move |level, _, cx| {
        if let Some(level) = level {
            view.update(cx, |this, cx| this.pick_default("thinking", &level, cx)).ok();
        }
    })), false)
}
