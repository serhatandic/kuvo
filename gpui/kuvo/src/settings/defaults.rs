//! Draw the computer's existing choices together. Changes still go to each
//! row with its own revision, including when the picker stays open.
use super::{Reading, SettingsView, rows::{Act, At, Block, Control}};
use crate::model_picker::{ChipWords, ModelPicker, SessionDefaults};
use gpui::{Context, Entity};
use kuvo_box::settings_pages::{Can, Row};
use std::rc::Rc;

pub(super) fn combine(blocks: &mut Vec<Block>, saving: bool, fresh: bool) {
    // COMPAT(2027-03-11): Older computers send a failed read as the whole Defaults
    // card. Draw it as the same retryable notice as current computers until they update.
    for block in blocks.iter_mut() {
        if let Block::Group(_, _, rows) = block
            && let [row] = rows.as_slice()
            && row.key == "row-defaults-unavailable"
        {
            let words = if row.title == "This machine's settings still come from your Mac. Connect it from Kuvo Code on your Mac once." {
                "Can’t read model defaults. Try again after Kuvo updates on this computer.".into()
            } else {
                row.title.clone()
            };
            *block = Block::Note { key: "note-models-0".into(), words, busy: false, warning: true };
        }
    }
    let Some(models) = blocks.iter().position(|block| matches!(block, Block::Group(_, _, rows) if rows.iter().any(|row| row.key == "row-new-model" && matches!(row.control, Control::ModelChoice { .. })))) else { return };
    let Some(sessions) = blocks.iter().position(|block| matches!(block, Block::Group(_, _, rows) if rows.iter().any(|row| row.key == "row-agent") && rows.iter().any(|row| row.key == "row-thinking"))) else { return };
    let Block::Group(title, _, rows) = &mut blocks[models] else { return };
    let mut model = rows.remove(rows.iter().position(|row| row.key == "row-new-model").unwrap());
    // (A computer that suggests prompts has that model here too.)
    let suggests = rows.iter().any(|row| row.key == "row-suggestion-model");
    *title = if suggests { "Titles, Suggestions and Subagents" } else { "Session Titles and Subagents" }.into();
    let Block::Group(_, note, rows) = &mut blocks[sessions] else { return };
    model.title = "Default model".into();
    model.detail.clear();
    if !fresh {
        *note = "Can’t confirm which model will start until this computer responds.".into();
    } else if saving {
        *note = "Checking which model will start…".into();
    } else if !rows.iter().any(|row| row.key == "row-default-mode") && note.contains("in Models") {
        *note = "If you don’t pick a model, Kuvo tries the selected account’s first available model, then the default model.".into();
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

impl SettingsView {
    fn default_row(&self, id: &str) -> Option<&Row> {
        let section = if id == "new-model" { "models" } else { "new-sessions" };
        let Reading::Ready(page) = self.pages.get(section)? else { return None };
        page.row(id)
    }

    pub(super) fn pick_default(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        let Some(row) = self.default_row(id) else { return };
        if row.can != Some(Can::Yes) || row.words() == Some(value) { return }
        let section = if id == "new-model" { "models" } else { "new-sessions" };
        self.act(Act::Change { at: At::of(section, row), value: serde_json::json!(value), asked: false }, cx);
    }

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
            effort: Some(thinking.title.clone()),
            ..Default::default()
        })
    }
}

/// Only the default model has a separate thinking setting, including when the model is automatic.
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
