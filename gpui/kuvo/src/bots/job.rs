//! A bot's job on its page: read as a page, and changed with Edit and Save, as a note is. Its
//! words are one of the bot's profile fields, so what's written of them survives leaving the page
//! and restarting, and goes only with the person's own Cancel.
use std::sync::Arc;

use super::*;
use kuvo_ui::markdown::{self, Block};

/// How the Job tab is being read on the page shown.
#[derive(Default)]
pub(super) struct JobView {
    pub editing: bool,
    /// The job as it's drawn.
    text: String,
    pub blocks: Arc<[Block]>,
}

/// What the Job tab shows, under its line.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum JobBody {
    Read(String),
    /// It has none yet.
    None,
    Editing,
}

impl BotsView {
    fn job_field(&self) -> Option<&FieldDraft> {
        Some(&self.profiles.get(self.profile_shown.as_ref()?)?[ProfileField::Instructions as usize])
    }

    /// The job as the bot has it.
    fn kept_job(&self) -> &str {
        let kept = self.job_field().and_then(FieldDraft::baseline);
        kept.or_else(|| Some(self.bot()?.job_details.as_str())).unwrap_or_default().trim()
    }

    /// Its job changed since the page was read: by Chief, the bot itself or another window.
    pub(super) fn job_elsewhere(&self) -> bool {
        self.snapshot().zip(self.bot()).is_some_and(|(page, bot)| page.bot.job_details != bot.job_details)
    }

    /// It was written on, and not saved.
    pub(super) fn job_changed(&self) -> bool {
        self.job_field().is_some_and(|field| {
            field.generation != field.clean_generation && field.baseline().is_some_and(|kept| kept.trim() != field.text.trim())
        })
    }

    pub(super) fn job_saving(&self) -> bool {
        self.job_field().is_some_and(|field| field.pending.is_some() || field.queued.is_some())
    }

    /// Why the last save of it wasn't taken.
    pub(super) fn job_error(&self) -> Option<&str> {
        Some(self.job_field()?.error.as_ref()?.message.as_str())
    }

    pub(super) fn can_edit_job(&self) -> bool {
        !self.read_only() && self.sheet().is_none() && self.job_field().is_some_and(|field| field.baseline().is_some())
    }

    pub(super) fn job_body(&self) -> JobBody {
        match self.kept_job() {
            _ if self.overview.job.editing => JobBody::Editing,
            "" => JobBody::None,
            job => JobBody::Read(job.to_owned()),
        }
    }

    /// Before the page is drawn from it.
    pub(super) fn sync_job(&mut self) {
        let text = self.kept_job();
        if self.overview.job.text != text {
            let text = text.to_owned();
            self.overview.job.blocks = markdown::parse(&text).into();
            self.overview.job.text = text;
        }
    }

    pub fn edit_job(&mut self, cx: &mut Context<Self>) {
        if self.overview.job.editing || !self.can_edit_job() {
            return;
        }
        self.overview.job.editing = true;
        self.selection.clear();
        self.wants_focus = Some(self.details.focus_handle(cx));
        self.rebuild(cx);
    }

    /// Back to reading it: what was written stays, as its draft.
    pub(super) fn leave_job(&mut self) {
        self.overview.job.editing = false;
    }

    pub fn save_job(&mut self, cx: &mut Context<Self>) {
        self.capture_profile(cx);
        if self.overview.job.editing && self.job_changed() && !self.job_saving() {
            self.queue_profile(&[ProfileField::Instructions], true, cx);
            self.rebuild(cx);
        }
    }

    /// Out of the edit: what was written goes, with a way back.
    pub fn cancel_job(&mut self, cx: &mut Context<Self>) {
        self.capture_profile(cx);
        if !self.overview.job.editing || self.job_saving() {
            return;
        }
        if self.job_changed() && let Some(text) = self.job_field().map(|field| field.text.clone()) {
            self.field_back(ProfileField::Instructions, cx);
            self.toast("Changes discarded", Some(memory::Undone::Job(text)), cx);
        }
        self.end_job(cx);
    }

    pub(super) fn end_job(&mut self, cx: &mut Context<Self>) {
        self.leave_job();
        self.wants_focus = Some(self.focus.clone());
        self.rebuild(cx);
    }

    /// Words let go of, back in the field.
    pub(super) fn job_again(&mut self, text: String, cx: &mut Context<Self>) {
        self.details.update(cx, |field, cx| field.set_text_at_start(text, cx));
        self.capture_profile(cx);
        self.leave_note(cx);
        self.overview.tab = overview::Tab::Job;
        self.edit_job(cx);
        self.rebuild(cx);
    }

    pub(super) fn job_key(&mut self, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Changed => {
                self.capture_profile(cx);
                cx.notify();
            }
            TextFieldEvent::Submit(_) => self.save_job(cx),
            TextFieldEvent::Cancel if !self.job_changed() && !self.job_saving() => self.end_job(cx),
            TextFieldEvent::Cancel => {}
        }
    }
}
