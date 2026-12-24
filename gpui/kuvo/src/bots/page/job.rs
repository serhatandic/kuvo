//! Job: what the bot takes care of, as a page to read, and the field it's changed in.
use super::*;
use crate::bots::job::JobBody;
use kuvo_ui::markdown::{Markdown, Selectable};

impl BotsView {
    pub(super) fn job(&self, body: JobBody, cx: &mut Context<Self>) -> AnyElement {
        let error = self.job_error().map(|error| {
            div().debug_selector(|| "bot-edit-error".into()).child(Notice::said(format!("bot-edit-error-{error}"), NoticeTone::Error, error.to_owned()))
        });
        let body = match body {
            JobBody::None => self.no_job(cx),
            JobBody::Read(_) => div()
                .debug_selector(|| "bot-job-text".into())
                .max_w(READING_WIDTH)
                .child(Markdown::from_blocks("bot-job", self.overview.job.blocks.clone()).wrap_code().selectable(Selectable::new(self.selection.clone(), "job", &[])))
                .into_any_element(),
            JobBody::Editing => self.job_editor(cx),
        };
        let conflict = self.job_conflict().filter(|_| self.overview.job.editing).cloned().map(|changed| {
            let (title, keep, who) = match changed.by {
                Some(by) => (format!("{by} changed this job while you were editing"), format!("Keep {by}’s"), by),
                None => ("This job changed while you were editing".into(), "Keep the New One".into(), "Now".into()),
            };
            self.pick_between("bot-job", title, [&keep, "Save Mine"], Some([(who, changed.theirs), ("You".into(), changed.yours)]), [Self::cancel_job, Self::save_my_job], cx)
        });
        div().pt(space::S5).flex().flex_col().gap(space::S3).children(error).children(conflict).child(body).into_any_element()
    }

    fn no_job(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(bot) = self.bot() else { return div().into_any_element() };
        if let Some(computer) = self.last_known() {
            return Empty::new("job-empty", format!("No job when {computer} was last online"))
                .then(format!("If {} has one now, it shows when {computer} is back.", bot.name))
                .page()
                .into_any_element();
        }
        let empty = Empty::new("job-empty", "No job yet")
            .then(format!("Say what {} takes care of, what it may do by itself, and what it should ask you first. You can also just tell it in chat.", bot.name))
            .page();
        if !self.can_edit_job() {
            return empty.into_any_element();
        }
        let label = if self.job_changed() { "Continue Writing" } else { "Write the Job" };
        empty.action(Button::new("bot-job-write", label).on_click(cx.listener(|this, _, _, cx| this.edit_job(cx)))).into_any_element()
    }

    fn job_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        apart(
            div()
                .id("bot-job-editor")
                .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.save_job(cx);
                    } else {
                        kuvo_ui::tab_order::moves_focus(event, window, cx);
                    }
                }))
                .child(framed().child(kuvo_ui::TextInput::new(&self.details).selector("bot-job-details").multi_line(4))),
        )
        .into_any_element()
    }

    /// When the job was last changed, where that's known.
    pub fn job_since(&self) -> Option<String> {
        let page = self.snapshot().filter(|_| !self.job_elsewhere())?;
        if page.job_by.as_deref() == Some("kuvo") {
            return Some("Written by Kuvo".into());
        }
        Some(format!("Changed {}", kuvo_box::display_words::age_in_words(page.job_changed?, self.now())?))
    }

    /// The tab line's end: how the job stands, and what can be done with it.
    pub(super) fn job_end(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let end = div().min_w_0().flex().items_center().gap(space::S2);
        let standing = self.standing().map(|words| self.standing_words(words, cx));
        if self.overview.job.editing && self.job_conflict().is_some() {
            return standing.map(|words| end.child(words).into_any_element());
        }
        if self.overview.job.editing {
            let saving = self.job_saving();
            let held = self.read_only() || !self.job_changed() || self.bot().is_none_or(|bot| self.change_pending(&bot.id));
            return Some(
                end.children(standing).child(Button::new("bot-job-cancel", "Cancel").ghost().size(ButtonSize::Small).disabled(saving).on_click(cx.listener(|this, _, _, cx| this.cancel_job(cx))))
                    .child(
                        Button::new("bot-job-save", "Save")
                            .primary()
                            .size(ButtonSize::Small)
                            .loading(saving)
                            .disabled(!saving && held)
                            .on_click(cx.listener(|this, _, _, cx| this.save_job(cx))),
                    )
                    .into_any_element(),
            );
        }
        if self.bot().is_none() || self.job_body() == JobBody::None || !self.can_edit_job() {
            return standing.map(|words| end.child(words).into_any_element());
        }
        let draft = self.job_changed();
        let said = standing.or_else(|| {
            let said = if draft { "Unsaved changes".to_owned() } else { self.job_since()? };
            Some(self.standing_words(said, cx))
        });
        let edit = Button::new("bot-job-edit", if draft { "Continue" } else { "Edit" }).outlined().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.edit_job(cx)));
        Some(end.children(said).child(edit).into_any_element())
    }
}
