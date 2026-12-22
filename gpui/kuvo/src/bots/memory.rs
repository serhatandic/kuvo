//! Keep the field and its original revision together until the owner accepts
//! the edit. A late page read must never rebase a draft onto someone else's text.
use super::*;
use crate::unsent;
use kuvo_box::bots::{MemoryEdit, PageSection};

#[derive(Hash, Eq, PartialEq, Clone)]
pub(super) struct FileKey {
    owner: (String, String),
    session: String,
    file: String,
}

impl FileKey {
    // The revision belongs to the draft, even when a new page has different text.
    // Encode the components together so punctuation in a file name is unambiguous.
    fn prefix(&self) -> String {
        SentEdit::prefix(&format!("bot-memory:{}@", serde_json::json!([self.owner, self.session, self.file])))
    }
}

pub(super) struct MemoryDraft {
    pub field: Entity<TextField>,
    original: String,
    revision: String,
    pub error: Option<String>,
    _changed: Subscription,
}

impl MemoryDraft {
    fn forget(&self, key: &FileKey, cx: &mut App) {
        let slot = key.prefix() + &self.revision;
        if unsent::words(&slot, cx).as_deref() == Some(self.field.read(cx).text()) {
            unsent::keep_draft(slot, None, cx);
        }
    }

    pub fn changed(&self, cx: &App) -> bool {
        self.field.read(cx).text() != self.original
    }
}

impl BotsView {
    pub(super) fn memory_section(&self) -> Option<&PageSection> {
        self.snapshot()?.sections.iter().find(|section| section.id == "memory")
    }

    fn file_key(&self) -> Option<FileKey> {
        let file = self
            .memory_section()?
            .rows
            .iter()
            .find(|r| matches!(r.action.as_deref(), Some("edit" | "open")))?;
        self.memory_key(&file.title)
    }

    fn memory_key(&self, file: &str) -> Option<FileKey> {
        Some(FileKey {
            owner: self.page_key()?,
            session: self.snapshot()?.bot.session.clone(),
            file: file.to_owned(),
        })
    }

    pub(super) fn has_memory_draft(&self, file: &str, cx: &App) -> bool {
        let Some(key) = self.memory_key(file) else { return false };
        // After reopening the page, only the selected file has a field.
        match self.memory_drafts.get(&key) {
            Some(draft) => draft.changed(cx),
            None => unsent::has_draft_under(&key.prefix(), cx),
        }
    }

    pub(super) fn memory_draft(&self) -> Option<&MemoryDraft> {
        self.memory_drafts.get(&self.file_key()?)
    }

    pub(super) fn sync_memory(&mut self, cx: &mut Context<Self>) {
        let key = (self.overview.tab == overview::Tab::Memory && !self.overview.memory.loading)
            .then(|| self.file_key())
            .flatten();
        self.memory_drafts
            .retain(|file, draft| Some(file) == key.as_ref() || draft.changed(cx));
        let Some(key) = key else { return };
        let Some(row) = self
            .memory_section()
            .and_then(|s| s.rows.iter().find(|r| r.title == key.file))
        else {
            return;
        };
        let read_only =
            self.read_only() || self.overview.failed || self.is_busy("memory") || row.action.as_deref() != Some("edit");
        if let Some(draft) = self.memory_drafts.get(&key)
            && (draft.revision == row.meta || draft.changed(cx))
        {
            if draft.field.read(cx).is_read_only() != read_only {
                draft.field.update(cx, |field, cx| field.set_read_only(read_only, cx));
            }
            return;
        }
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .in_frame()
                .tab_stop()
                .multi_line(8, 18)
                .markdown()
                .submits_on_enter(false);
            field.set_text_at_start(row.detail.clone(), cx);
            field.set_read_only(read_only, cx);
            field
        });
        let original = field.read(cx).text().to_owned();
        let prefix = key.prefix();
        let mut revision = row.meta.clone();
        if let Some((since, draft)) = unsent::draft_under(&prefix, cx) {
            if draft.words != original {
                revision = since;
                field.update(cx, |field, cx| field.set_text_at_start(draft.words, cx));
            } else if !read_only && !self.overview.reading {
                // The last save may have completed after the window closed.
                unsent::keep_draft(prefix + &since, None, cx);
            }
        }
        let editing = key.clone();
        let changed = cx.subscribe(&field, move |this, field, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Changed)
                && let Some(draft) = this.memory_drafts.get(&editing)
            {
                let words = field.read(cx).text();
                let written = draft.changed(cx).then(|| Written { words: words.to_owned(), ..Default::default() });
                unsent::keep_draft(editing.prefix() + &draft.revision, written, cx);
            }
            cx.notify();
        });
        self.memory_drafts.insert(
            key,
            MemoryDraft {
                field,
                original,
                revision,
                error: None,
                _changed: changed,
            },
        );
    }

    pub(super) fn toggle_memory(&mut self, file: String, cx: &mut Context<Self>) {
        if self.file_key().is_some_and(|key| key.file == file) {
            self.overview.memory.folded = !self.overview.memory.folded;
            self.rebuild(cx);
        } else {
            self.select_memory(file, cx);
        }
    }

    fn select_memory(&mut self, file: String, cx: &mut Context<Self>) {
        if self.read_only()
            || self.is_busy("memory")
            || !self
                .memory_section()
                .is_some_and(|s| s.rows.iter().any(|row| row.title == file))
        {
            return;
        }
        self.overview.memory.folded = false;
        self.overview.memory.file = Some(file);
        self.overview.memory.loading = true;
        self.read_overview(cx);
        self.rebuild(cx);
    }

    pub(super) fn save_memory(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.file_key() else { return };
        let id = key.owner.1.clone();
        if self.read_only() || self.overview.failed || self.overview.memory.loading || self.change_pending(&id) {
            return;
        }
        let Some(draft) = self.memory_drafts.get_mut(&key) else {
            return;
        };
        if draft.field.read(cx).is_read_only() || !draft.changed(cx) {
            return;
        }
        draft.error = None;
        let edit = MemoryEdit {
            file: key.file.clone(),
            revision: draft.revision.clone(),
            text: draft.field.read(cx).text().to_owned(),
        };
        let saved = edit.text.clone();
        let busy = format!("{id}/memory");
        self.set_busy(&busy, "Saving…");
        self.run_on(
            self.owner_client(),
            busy.clone(),
            move |client| {
                client.change_bot(
                    &id,
                    &BotChange {
                        memory: Some(edit),
                        ..Default::default()
                    },
                )
            },
            move |this, answer, cx| {
                this.done(&busy);
                let error = match answer {
                    Ok(Outcome::Done(_)) => None,
                    Ok(Outcome::Held(_)) => Some("The computer hasn’t confirmed the save.".to_owned()),
                    Err(e) => Some(e.to_string()),
                };
                if let Some(error) = error {
                    if let Some(draft) = this.memory_drafts.get_mut(&key) {
                        draft.error = Some(error);
                    }
                } else {
                    if let Some(draft) = this.memory_drafts.remove(&key) {
                        draft.forget(&key, cx);
                    }
                    if this.page_key().as_ref() == Some(&key.owner) {
                        // What was saved stays on screen, to read, until its new revision is here.
                        if let Some((page, _)) = this.overview.cache.get_mut(&key.owner)
                            && let Some(row) = page.sections.iter_mut().filter(|s| s.id == "memory").flat_map(|s| &mut s.rows).find(|r| r.title == key.file)
                        {
                            row.detail = saved;
                            row.meta.clear();
                            row.action = Some("open".into());
                        }
                        this.read_overview(cx);
                    } else {
                        this.overview.cache.remove(&key.owner);
                    }
                }
            },
            cx,
        );
        self.rebuild(cx);
    }

    pub(super) fn reload_memory(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.file_key()
            && !self.read_only()
            && !self.is_busy("memory")
        {
            if let Some(draft) = self.memory_drafts.remove(&key) {
                draft.forget(&key, cx);
            }
            self.select_memory(key.file, cx);
        }
    }
}
