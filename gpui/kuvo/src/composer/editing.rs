//! A waiting message edited in place (`queue.edit`): the composer holds its words and files, Save
//! (Return) puts them back in its slot under the revision it was opened at, and Esc puts back
//! what was written before. Its box decides it between deliveries, so it never goes twice; one
//! the agent took first says so, and the change stays here to send as a new message.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, StatefulInteractiveElement, ParentElement, SharedString, Styled, Task, div, prelude::FluentBuilder};
use kuvo_box::queue::{NotEdited, Opened};
use kuvo_box::quoting::Quote;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize, theme::space};

use super::{Composer, ComposerEvent, Note, ahead_of};
use crate::unsent::Written;

/// How many of its box's heartbeats a save answered busy is tried again at (each at most 5 s apart).
const BUSY_HEARD: u32 = 6;
/// Typing after a pause renews the edit's hold straight away; continuous typing renews at most
/// this often, so a long edit never relies on the box's heartbeats alone.
const TYPING_RENEW_AFTER: Duration = Duration::from_secs(2);

/// The message being edited, and what the composer held before.
pub(super) struct Editing {
    pub(super) id: String,
    revision: u32,
    /// Waiting in the queue over the composer (else sent, shown in the conversation).
    queued: bool,
    /// The words it was opened with: an edit that changed nothing asks nothing.
    opened: String,
    kept: Kept,
    saving: bool,
    /// When it last renewed the box's hold on this message.
    renewed: Instant,
    /// Renews the box's hold on this message while the edit is open, as its line is heard.
    _renew: Option<Task<()>>,
}

/// What was in the composer when Edit opened: back after Save or Esc.
#[derive(Default)]
struct Kept {
    text: String,
    attached: Vec<PathBuf>,
    quotes: Vec<Quote>,
    /// The names its files were written as, kept with them.
    names: Vec<(PathBuf, String)>,
}

impl Editing {
    /// What was being written before, and whether the message being changed, now `words`, is as it was.
    pub(super) fn before(&self, words: &str) -> (Written, bool) {
        let Kept { text, attached, quotes, names } = &self.kept;
        let before = Written { words: text.clone(), pasted: Vec::new(), files: attached.clone(), names: names.clone(), quotes: quotes.iter().map(|quote| (quote.text.clone(), quote.response.clone())).collect() };
        (before, self.opened == words)
    }
}

/// Edit on another message while one is open: saved or let go first, as you say.
pub(super) struct NextEdit {
    id: String,
    opened: Opened,
    queued: bool,
}

impl Composer {
    /// The message being edited here, by id.
    pub(crate) fn editing_id(&self) -> Option<&str> {
        self.editing.as_ref().map(|editing| editing.id.as_str())
    }

    /// `opened` in the composer to change: what's written now is kept, back after Save or Esc.
    /// With another open and changed, it asks first (`next_edit`).
    pub fn begin_edit(&mut self, id: String, opened: Opened, queued: bool, cx: &mut Context<Self>) {
        // (A message brought back with ↑ goes: what was being written is what's kept.)
        self.leave_history(cx);
        if let Some(editing) = &self.editing {
            if editing.id == id {
                return;
            }
            if self.text(cx) != editing.opened || editing.saving {
                self.next_edit = Some(NextEdit { id, opened, queued });
                cx.notify();
                return;
            }
        }
        let kept = match self.editing.take() {
            // (One open and unchanged: let go, what was written before still kept.)
            Some(editing) => {
                self.release_edit(editing.id, cx);
                editing.kept
            }
            None => {
                let names = self.sent_names(&self.attached);
                Kept { text: self.text(cx), attached: std::mem::take(&mut self.attached), quotes: std::mem::take(&mut self.quotes), names }
            }
        };
        self.clear_attachments(cx);
        self.field.update(cx, |field, cx| {
            field.set_text("", cx);
            field.set_error(None, cx);
        });
        self.note = None;
        let words = opened.draft.clone();
        let renew = self.edit_lease(id.clone(), cx);
        self.editing = Some(Editing { id: id.clone(), revision: opened.revision, queued, opened: words.clone(), kept, saving: false, renewed: cx.background_executor().now(), _renew: renew });
        self.renew_edit_now(id, cx);
        self.restore(&words, opened.every_file(), cx);
        cx.emit(ComposerEvent::Outgoing);
        cx.notify();
    }

    /// Esc: the edit let go, and what was written before back as it was. Its message waits as it
    /// was, queued again.
    pub(crate) fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|editing| editing.saving) {
            return;
        }
        self.next_edit = None;
        if let Some(editing) = &self.editing {
            self.release_edit(editing.id.clone(), cx);
        }
        self.end_edit(cx);
    }

    /// The person typed in the open edit: renew its hold straight away after a pause (and at most
    /// every `TYPING_RENEW_AFTER` while typing goes on), not only on a box heartbeat.
    pub(super) fn edit_typed(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(editing) = self.editing.as_ref() else { return };
        if now.saturating_duration_since(editing.renewed) < TYPING_RENEW_AFTER {
            return;
        }
        let id = editing.id.clone();
        self.renew_edit_now(id, cx);
    }

    /// Renews the edit's hold on `id` now, off the UI thread.
    fn renew_edit_now(&mut self, id: String, cx: &mut Context<Self>) {
        let super::Target::Session { id: session, .. } = self.target.clone() else { return };
        let client = self.client.clone();
        let now = cx.background_executor().now();
        let Some(editing) = self.editing.as_mut() else { return };
        if editing.id != id {
            return;
        }
        editing.renewed = now;
        self.spawn(cx, move || client.renew_queued(&session, &id), |_, _, cx| cx.notify());
    }

    /// Renews the edit's hold on `id` each time its box's line is heard (a heartbeat, or after a
    /// reconnect), until the edit closes or the box says it isn't held any more.
    fn edit_lease(&self, id: String, cx: &mut Context<Self>) -> Option<Task<()>> {
        let super::Target::Session { id: session, .. } = self.target.clone() else { return None };
        let client = self.client.clone();
        Some(cx.spawn(async move |this, cx| {
            loop {
                let line = client.line();
                line.next_heard().recv().await;
                let still = this
                    .update(cx, |composer, _| {
                        composer.editing.as_ref().is_some_and(|editing| editing.id == id)
                    })
                    .unwrap_or(false);
                if !still {
                    break;
                }
                let (client, session, call_id) = (client.clone(), session.clone(), id.clone());
                let renewed = cx
                    .background_executor()
                    .spawn(async move { client.renew_queued(&session, &call_id) })
                    .await;
                match renewed {
                    Ok(true) => {
                        let _ = this.update(cx, |composer, cx| {
                            if let Some(editing) = composer.editing.as_mut().filter(|editing| editing.id == id) {
                                editing.renewed = cx.background_executor().now();
                            }
                        });
                    }
                    Err(NotEdited::Failed(_)) => {}
                    _ => break,
                }
            }
        }))
    }

    /// Tells its box an edit is let go without saving: its message goes on as it waited.
    fn release_edit(&mut self, id: String, cx: &mut Context<Self>) {
        let super::Target::Session { id: session, .. } = self.target.clone() else { return };
        let client = self.client.clone();
        self.spawn(cx, move || client.cancel_queued(&session, &id), |this, result, cx| {
            if let Err(kuvo_box::queue::NotEdited::Failed(error)) = result {
                this.set_note(Note {
                    text: format!("It couldn’t be let go: {}", kuvo_box::accounts::said(&error)).into(),
                    warning: true,
                }, cx);
            }
            cx.notify();
        });
    }

    /// What was written before Edit, back in the composer in place of the edit.
    fn end_edit(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else { return };
        let Kept { text, attached, quotes, names } = editing.kept;
        self.clear_attachments(cx);
        self.attach_as(attached, names, cx);
        self.set_quotes(quotes, cx);
        self.field.update(cx, |field, cx| {
            field.set_text(text, cx);
            field.set_error(None, cx);
        });
        cx.emit(ComposerEvent::Outgoing);
        cx.notify();
    }

    /// Return while editing: its words and files saved in its place, from the revision it was
    /// opened at. Taken by the agent first, it says so and the change stays to send as new. One
    /// still being handed to the agent (its box says busy) is saved again each time that box is
    /// next heard from (its line's hello or heartbeat), never on a timer of the app's own, up to
    /// `BUSY_HEARD` times; still busy, the box's words say so.
    pub fn save_edit(&mut self, cx: &mut Context<Self>) {
        self.save_edit_once(BUSY_HEARD, cx);
    }

    fn save_edit_once(&mut self, again: u32, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.as_mut() else { return };
        let words = self.field.read(cx).text().to_owned();
        if words.trim().is_empty() && self.attached.is_empty() {
            return;
        }
        editing.saving = true;
        let (id, revision) = (editing.id.clone(), editing.revision);
        // (Shown as saved on one of yours drawn from here, until its box's copy takes its place.)
        let (edited, shown_words, shown_files) = (id.clone(), words.clone(), self.attached.clone());
        let super::Target::Session { id: session, .. } = self.target.clone() else { return };
        let (client, delivery) = (self.client.clone(), self.delivery_box.clone());
        let (paths, here, pasted) = (self.attached.clone(), client.here(), crate::pasted::folder(cx));
        let names = self.sent_names(&paths);
        cx.notify();
        let work = move || {
            let files = kuvo_box::parts::carried(&paths, here, &|path| path.starts_with(&pasted)).map_err(|why| NotEdited::Failed(kuvo_box::Error::BadAnswer(why)))?;
            let files = super::names::named_files(files, &paths, &names);
            // (A draft still waiting at this computer is edited there; one its conversation has, in
            // its queue.)
            match delivery.save_edit(&session, &id, &words, &files, revision) {
                Err(not) if not.elsewhere() => {}
                saved => return saved,
            }
            client.save_queued(&session, &id, &words, &files, revision)
        };
        self.spawn(cx, work, move |this, saved, cx| {
            if let Some(editing) = this.editing.as_mut() {
                editing.saving = false;
            }
            match saved {
                Ok(_) => {
                    if let Some(outgoing) = this.outgoing.iter_mut().find(|outgoing| outgoing.id == edited) {
                        outgoing.words = shown_words;
                        outgoing.files = shown_files;
                        // (What was pasted was of the words before: its box keeps no marks for an edit.)
                        outgoing.draft.pasted.clear();
                    }
                    this.end_edit(cx);
                    this.note = None;
                    this.open_next_edit(cx);
                }
                // (Only where its box's line runs: tests and shots say it at once.)
                Err(NotEdited::Busy(_)) if again > 0 && this.live && this.editing.as_ref().is_some_and(|editing| editing.id == edited) => {
                    if let Some(editing) = this.editing.as_mut() {
                        editing.saving = true;
                    }
                    let heard = this.delivery_box.client.line().next_heard();
                    this.tasks.push(cx.spawn(async move |this, cx| {
                        heard.recv().await;
                        this.update(cx, |this, cx| {
                            if this.editing.as_ref().is_some_and(|editing| editing.id == edited) {
                                this.save_edit_once(again - 1, cx);
                            }
                        }).ok();
                    }));
                }
                Err(NotEdited::Busy(said)) => this.set_note(Note { text: said.into(), warning: true }, cx),
                Err(NotEdited::Stale(now, note)) => {
                    if let Some(editing) = this.editing.as_mut() {
                        editing.revision = now;
                    }
                    if let Some(note) = note {
                        this.set_note(Note { text: note.into(), warning: true }, cx);
                    }
                }
                Err(NotEdited::Delivered(_, note) | NotEdited::Gone(_, note)) => this.went_meanwhile(note, cx),
                Err(NotEdited::Failed(error)) => this.set_note(Note { text: format!("It couldn’t be saved: {}", kuvo_box::accounts::said(&error)).into(), warning: true }, cx),
            }
            cx.notify();
        });
    }

    /// The agent took it (or it was taken back elsewhere) before the edit was saved: the change
    /// stays here, ahead of what was written before, to send as a new message, as its box's `note`
    /// says.
    fn went_meanwhile(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else { return };
        self.next_edit = None;
        let Kept { text, attached, quotes, names } = editing.kept;
        let edited = self.text(cx);
        self.attach_as(attached, names, cx);
        self.set_quotes(quotes, cx);
        self.field.update(cx, |field, cx| field.set_text(ahead_of(&edited, &text), cx));
        self.note = note.map(|text| Note { text: text.into(), warning: false });
        self.noted = self.text(cx);
        cx.emit(ComposerEvent::Outgoing);
    }

    /// Save on the question before another Edit: this one saved, then the other opened.
    pub(crate) fn save_then_next(&mut self, cx: &mut Context<Self>) {
        self.save_edit(cx);
    }

    /// Discard on the question before another Edit: this one let go, the other opened.
    pub(crate) fn discard_then_next(&mut self, cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|editing| editing.saving) {
            return;
        }
        if let Some(editing) = self.editing.as_mut() {
            // (Its words as opened: the next Edit takes its place without asking.)
            let opened = editing.opened.clone();
            self.field.update(cx, |field, cx| field.set_text(opened, cx));
        }
        self.open_next_edit(cx);
    }

    /// Keep editing: the other Edit let go.
    pub(crate) fn keep_editing(&mut self, cx: &mut Context<Self>) {
        self.next_edit = None;
        cx.notify();
    }

    fn open_next_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(NextEdit { id, opened, queued }) = self.next_edit.take() {
            self.begin_edit(id, opened, queued, cx);
        }
    }

    /// The slim strip over the field while editing: what's edited and how to let it go; or, with
    /// another Edit asked for, whether to save or discard this one first.
    pub(super) fn editing_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.editing.as_ref()?;
        let c = cx.theme().colors.clone();
        let row = div().flex().items_center().gap(space::S1_5).text_ui(TypeSize::Caption).text_color(c.text_muted)
            .child(Icon::new(IconName::Pencil).size(IconSize::Nav).color(c.text_faint));
        if self.next_edit.is_some() {
            return Some(row
                .debug_selector(|| "editing-ask".into())
                .child(div().flex_1().min_w_0().child("Save your change to this message first?"))
                .child(div().debug_selector(|| "editing-ask-save".into()).child(Button::new("editing-ask-save", "Save").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.save_then_next(cx)))))
                .child(div().debug_selector(|| "editing-ask-discard".into()).child(Button::new("editing-ask-discard", "Discard").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.discard_then_next(cx)))))
                .child(div().debug_selector(|| "editing-ask-keep".into()).child(Button::new("editing-ask-keep", "Keep Editing").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.keep_editing(cx)))))
                .into_any_element());
        }
        let what: SharedString = if editing.queued { "Editing your queued message".into() } else { "Editing your message".into() };
        Some(row
            .debug_selector(|| "editing-strip".into())
            .child(div().text_color(c.text).child(what))
            .child("·")
            .child(div().debug_selector(|| "editing-cancel".into()).id("editing-cancel").cursor_pointer().hover(|d| d.text_color(c.text))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
                .child("Esc to cancel"))
            .into_any_element())
    }

    /// Send's place while editing: Save, busy while it goes.
    pub(super) fn save_button(&self, empty: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editing = self.editing.as_ref()?;
        Some(div()
            .debug_selector(|| "editing-save".into())
            .child(Button::new("editing-save", "Save").accent().pill().size(ButtonSize::Small)
                .tooltip(if cfg!(target_os = "macos") { "Save: it keeps its place and goes as changed (Return)" } else { "Save: it keeps its place and goes as changed (Enter)" })
                .disabled(empty || self.next_edit.is_some())
                .loading(editing.saving)
                .when(!editing.saving, |button| button.on_click(cx.listener(|this, _, _, cx| this.save_edit(cx)))))
            .into_any_element())
    }
}
