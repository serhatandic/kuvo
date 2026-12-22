use super::*;

impl BotsView {
    pub(super) fn memory_file(
        &self,
        file: String,
        name: Option<String>,
        (first, last): (bool, bool),
        open: bool,
        waiting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let saving = self.is_busy("memory");
        let id = format!("bot-file-{file}");
        // (A name its box gives it, its file's beside it; else its file's.)
        let mut row = ListRow::new(SharedString::from(id.clone()), name.clone().unwrap_or_else(|| file.clone()))
            .selector(id)
            .in_card(first, last);
        if name.is_some() {
            let selector = format!("bot-file-name-{file}");
            row = row.title_extra(div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_faint).child(file.clone()));
        }
        if !open && self.has_memory_draft(&file, cx) {
            let selector = format!("bot-draft-{file}");
            row = row.end_slot(
                div()
                    .debug_selector(move || selector)
                    .text_ui(TypeSize::Small)
                    .text_color(cx.theme().colors.text_muted)
                    .child("Draft"),
            );
        } else if open
            && let Some(draft) = self.memory_draft()
            && draft.changed(cx)
            && (saving || !draft.field.read(cx).is_read_only())
        {
            // (No taller than the row's words, so the rows don't move as it comes and goes.)
            row = row.end_slot(div().h(TypeSize::Body.line_height()).flex().items_center().child(
                Button::new("bot-memory-save", "Save")
                    .outlined()
                    .size(ButtonSize::Small)
                    .loading(saving)
                    .disabled(self.bot().is_none_or(|bot| self.change_pending(&bot.id)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.save_memory(cx);
                    })),
            ));
        }
        row = if waiting {
            let id = SharedString::from(format!("bot-file-waiting-{file}"));
            row.end_slot(kuvo_ui::small::spinner(id, IconSize::Nav, cx.theme().colors.text_faint))
        } else {
            row.end_slot(kuvo_ui::Disclosure::new(open))
        };
        if !saving
            && (!self.read_only()
                || self.memory_section().is_some_and(|section| {
                    section
                        .rows
                        .iter()
                        .any(|r| r.title == file && matches!(r.action.as_deref(), Some("edit" | "open")))
                }))
        {
            row = row
                .tab_stop()
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_memory(file.clone(), cx)));
        } else if !open {
            row = row.muted(true);
        }
        div().when(first, |d| d.pt(space::S5)).child(row).into_any_element()
    }

    pub(super) fn memory_editor(&self, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = self.memory_draft() else {
            return div().into_any_element();
        };
        let mut body = div().flex().flex_col().gap(space::S3).child(
            kuvo_ui::TextInput::new(&draft.field)
                .selector("bot-memory-field")
                .multi_line(8),
        );
        if let Some(error) = &draft.error {
            body = body.child(
                Notice::said("bot-memory-error", NoticeTone::Error, error.clone()).trailing(
                    Button::new("bot-memory-reload", "Discard edits and reload")
                        .disabled(self.read_only() || self.is_busy("memory"))
                        .on_click(cx.listener(|this, _, _, cx| this.reload_memory(cx))),
                ),
            );
        }
        ListRow::new("bot-memory", "")
            .in_card(false, last)
            .body(body)
            .into_any_element()
    }
}
