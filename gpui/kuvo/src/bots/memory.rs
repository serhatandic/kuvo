//! A bot's notes on its page (Memory): what's read of them, which are open, and the one being
//! edited. The box says the notes, and puts a save together with what the bot wrote meanwhile
//! (`bots.memory`). Here, the words being written stay with the note they were begun from until
//! the owner takes them: a late read never moves a draft onto someone else's text, and nothing but
//! the person's own Cancel lets one go.
use std::{sync::Arc, time::Duration};

use super::*;
use crate::unsent;
use kuvo_box::bot_memory::{Note, NoteChanged, NoteSave, NoteSaved, NoteText, NoteWords, Notes, Texts};
use kuvo_ui::{
    markdown::{self, Block},
    selection::{self, SelectionState, Unit},
};

/// How long after a read that failed it's tried again by itself.
const AGAIN: Duration = Duration::from_secs(30);
/// The most notes whose texts are asked for at once.
const ASKED: usize = 40;

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
pub(super) struct FileKey {
    owner: (String, String),
    session: String,
    pub file: String,
}

impl FileKey {
    // The revision belongs to the draft, even when the note says something else by now.
    // Encode the components together so punctuation in a file name is unambiguous.
    fn prefix(&self) -> String {
        self.slots("bot-memory")
    }

    fn summary_prefix(&self) -> String {
        self.slots("bot-memory-summary")
    }

    fn slots(&self, what: &str) -> String {
        SentEdit::prefix(&format!("{what}:{}@", serde_json::json!([self.owner, self.session, self.file])))
    }
}

/// A bot's notes as they were last read, there at once the next time its page is opened.
pub(super) struct Kept {
    session: String,
    /// Of the whole list.
    revision: String,
    /// In the order they're shown.
    pub notes: Vec<Note>,
    /// In the order the box said them.
    order: Vec<String>,
    texts: HashMap<String, Text>,
    /// Part of them couldn't be looked at: the box's words.
    pub failed: Option<String>,
    /// The bot's folder on its computer.
    folder: Option<String>,
    // COMPAT(2027-06-22): a computer from before `bots.memory` says its notes on the bot's page,
    // one text at a time. Goes with `Notes::of_page`.
    pub older: bool,
}

struct Text {
    revision: String,
    text: String,
    blocks: Arc<[Block]>,
}

impl Kept {
    fn new(session: String, older: bool) -> Self {
        Self { session, revision: String::new(), notes: Vec::new(), order: Vec::new(), texts: HashMap::new(), failed: None, folder: None, older }
    }

    /// Takes an answer. A note keeps its place, a new one coming first, unless they're `settled`
    /// again; one with a draft (`held`) stays though the bot removed it.
    fn take(&mut self, said: Notes, settled: bool, held: impl Fn(&str) -> bool) {
        self.revision = said.revision;
        if said.folder.is_some() {
            self.folder = said.folder;
        }
        if let Some(mut notes) = said.notes {
            self.failed = said.failed;
            self.order = notes.iter().map(|note| note.file.clone()).collect();
            for (ix, old) in self.notes.iter().enumerate() {
                if held(&old.file) && !self.order.contains(&old.file) {
                    notes.insert(ix.min(notes.len()), old.clone());
                }
            }
            if !settled {
                let places: HashMap<&str, usize> = self.notes.iter().enumerate().map(|(ix, note)| (note.file.as_str(), ix + 1)).collect();
                notes.sort_by_key(|note| (!note.always, places.get(note.file.as_str()).copied().unwrap_or(0)));
            }
            self.notes = notes;
        }
        if self.older {
            self.texts.clear();
        }
        for text in said.texts {
            self.keep_text(text);
        }
        self.texts.retain(|file, _| self.notes.iter().any(|note| &note.file == file));
    }

    /// In the order the box gave them.
    fn settle(&mut self) {
        let places: HashMap<&str, usize> = self.order.iter().enumerate().map(|(ix, file)| (file.as_str(), ix + 1)).collect();
        self.notes.sort_by_key(|note| (!note.always, places.get(note.file.as_str()).copied().unwrap_or(0)));
    }

    fn keep_text(&mut self, NoteText { file, text, revision }: NoteText) {
        let mut blocks = markdown::parse_with(&text, |link| named(link).is_some_and(|named| self.notes.iter().any(|note| note.file == named)));
        // (Its title is over it already.)
        if let (Some(Block::Heading(_, first)), Some(note)) = (blocks.first(), self.note(&file))
            && first.text == note.title
        {
            blocks.remove(0);
        }
        self.texts.insert(file, Text { revision, text, blocks: blocks.into() });
    }

    /// A note as it is now that it was saved, in its place.
    fn put(&mut self, note: Note, text: String) {
        self.order.retain(|file| file != &note.file);
        self.order.insert(0, note.file.clone());
        let words = NoteText { file: note.file.clone(), text, revision: note.revision.clone() };
        match self.notes.iter_mut().find(|old| old.file == note.file) {
            Some(old) => *old = note,
            None => self.notes.push(note),
        }
        self.keep_text(words);
    }

    /// The notes whose texts aren't here as they are now.
    fn missing(&self) -> Vec<String> {
        let here = |note: &&Note| note.failed.is_some() || self.texts.get(&note.file).is_some_and(|text| text.revision == note.revision);
        self.notes.iter().filter(|note| !here(note)).map(|note| note.file.clone()).collect()
    }

    fn note(&self, file: &str) -> Option<&Note> {
        self.notes.iter().find(|note| note.file == file)
    }

    pub fn blocks(&self, file: &str) -> Option<Arc<[Block]>> {
        self.texts.get(file).map(|text| text.blocks.clone())
    }
}

/// The note a link in another one leads to: `memory/ship.md`, or `ship.md` beside it.
fn named(link: &str) -> Option<String> {
    let link = link.split('#').next()?.trim_start_matches("./");
    let name = link.strip_prefix("memory/").unwrap_or(link);
    if !name.ends_with(".md") || name.contains(['/', '\\', ':']) {
        return None;
    }
    Some(if link == "MEMORY.md" { link.to_owned() } else { format!("memory/{name}") })
}

/// How the Memory tab is being read on the page shown.
#[derive(Default)]
pub(super) struct MemoryView {
    pub open: Vec<String>,
    /// Someone opened or closed one: a bot's only note no longer opens by itself.
    touched: bool,
    pub editing: Option<String>,
    pub reading: bool,
    /// To be read once the page is on screen (a bot's chat shows none of them).
    pub due: bool,
    /// The last read of them failed.
    pub failed: bool,
    /// The next list is laid out in its own order (the tab was just picked).
    settled: bool,
    /// The note whose text an older computer is asked for with the page.
    pub wanted: Option<String>,
}

/// The words being written for a note.
pub(super) struct MemoryDraft {
    pub field: Entity<TextField>,
    /// Its summary, where it has one of its own.
    pub summary: Option<Entity<TextField>>,
    /// What it said as this was begun, and whether that's really known (not for one brought back
    /// after a restart onto a note that changed since).
    original: NoteWords,
    known: bool,
    revision: String,
    pub error: Option<String>,
    /// Its computer couldn't be reached with it.
    pub lost: bool,
    /// The bot changed the same lines, or removed it.
    pub conflict: Option<Box<NoteChanged>>,
    _changed: Vec<Subscription>,
}

impl MemoryDraft {
    fn words(&self, cx: &App) -> NoteWords {
        NoteWords { text: self.field.read(cx).text().to_owned(), summary: self.summary.as_ref().map(|field| field.read(cx).text().to_owned()) }
    }

    pub fn changed(&self, cx: &App) -> bool {
        self.field.read(cx).text() != self.original.text
            || self.summary.as_ref().is_some_and(|field| Some(field.read(cx).text()) != self.original.summary.as_deref())
    }

    /// Leaves it where it's found again after a restart.
    fn keep(&self, key: &FileKey, cx: &mut App) {
        let words = self.words(cx);
        let written = |words: String| Written { words, ..Default::default() };
        let text = (words.text != self.original.text).then(|| written(words.text));
        let summary = (words.summary != self.original.summary).then_some(words.summary).flatten().map(written);
        unsent::keep_draft(key.prefix() + &self.revision, text, cx);
        unsent::keep_draft(key.summary_prefix() + &self.revision, summary, cx);
    }

    fn forget(&self, key: &FileKey, cx: &mut App) {
        let words = self.words(cx);
        for (slot, words) in [(key.prefix(), Some(words.text)), (key.summary_prefix(), words.summary)] {
            let slot = slot + &self.revision;
            if unsent::words(&slot, cx) == words {
                unsent::keep_draft(slot, None, cx);
            }
        }
    }

    fn lock(&self, locked: bool, cx: &mut App) {
        for field in std::iter::once(&self.field).chain(&self.summary) {
            field.update(cx, |field, cx| field.set_read_only(locked, cx));
        }
    }
}

/// What Undo puts back.
pub(super) enum Undone {
    /// Words let go of: with the note they were for, where the bot removed that.
    Draft { key: FileKey, draft: Box<MemoryDraft>, row: Option<(usize, Note)> },
    /// What was written of the job.
    Job(String),
}

/// What was just done, over the page's foot.
pub(super) struct Toasted {
    pub id: u64,
    pub words: String,
    undone: Undone,
}

/// What came of a save.
enum Came {
    Saved(Note, String),
    OnPage(NoteWords),
    Changed(Box<NoteChanged>),
    Lost,
    Refused(String),
}

/// What's under an open note's title.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum NoteBody {
    /// Its words, of this revision.
    Read(String),
    Coming,
    /// Its words aren't here, and can't be fetched now.
    Away(String),
    Editing,
}

impl BotsView {
    /// The session of the bot shown, which its page and its notes were read for.
    pub(super) fn shown_session(&self) -> Option<String> {
        match &self.shown {
            Shown::Bot(_) => Some(self.bot()?.session.clone()),
            Shown::Elsewhere(_) => Some(self.owner()?.session.clone()),
            _ => None,
        }
    }

    pub(super) fn kept_notes(&self) -> Option<&Kept> {
        let kept = self.overview.notes.get(&self.page_key()?)?;
        (Some(&kept.session) == self.shown_session().as_ref()).then_some(kept)
    }

    pub(super) fn shown_note(&self, file: &str) -> Option<&Note> {
        self.kept_notes()?.note(file)
    }

    // MARK: Reading

    /// Reads the notes as soon as the page is on screen.
    pub(super) fn want_notes(&mut self, cx: &mut Context<Self>) {
        self.overview.memory.due = true;
        cx.notify();
    }

    /// Reads the notes: the list, where it changed, then the texts that aren't here yet, so that
    /// each opens at once.
    pub(super) fn read_notes(&mut self, cx: &mut Context<Self>) {
        self.tasks.remove("notes-again");
        let (Some(key), Some(session)) = (self.page_key(), self.shown_session()) else { return };
        if self.unreached() {
            self.tasks.remove("read-notes");
            self.overview.memory.reading = false;
            return;
        }
        let kept = self.kept_notes();
        if kept.is_none() && self.overview.memory.reading {
            return;
        }
        // (An older computer says them on its page, which is read beside this.)
        if kept.is_some_and(|kept| kept.older) {
            return;
        }
        let known = kept.map(|kept| kept.revision.clone());
        let texts = kept.and_then(|kept| self.texts_to_read(kept));
        self.ask_notes(key, session, known, texts, cx);
    }

    /// The texts Memory needs and hasn't got (an empty list: all of them). Another tab needs none.
    fn texts_to_read(&self, kept: &Kept) -> Option<Vec<String>> {
        if self.overview.tab != overview::Tab::Memory {
            return None;
        }
        let mut missing = kept.missing();
        if missing.is_empty() {
            return None;
        }
        if kept.texts.is_empty() {
            missing.clear();
        }
        missing.truncate(ASKED);
        Some(missing)
    }

    /// `texts`: which to send along (an empty list: all of them).
    fn ask_notes(&mut self, key: (String, String), session: String, known: Option<String>, texts: Option<Vec<String>>, cx: &mut Context<Self>) {
        self.overview.memory.reading = true;
        cx.notify();
        let bot = key.1.clone();
        let asked = texts.is_some();
        self.run_on(
            self.owner_client(),
            "read-notes",
            move |client| {
                let texts = match &texts {
                    None => Texts::None,
                    Some(files) if files.is_empty() => Texts::All,
                    Some(files) => Texts::Of(files),
                };
                client.bot_notes(&bot, known.as_deref(), texts)
            },
            move |this, answer, cx| this.took_notes(key, session, asked, answer, cx),
            cx,
        );
    }

    fn took_notes(&mut self, key: (String, String), session: String, asked: bool, answer: kuvo_box::Result<Notes>, cx: &mut Context<Self>) {
        let shown = self.page_key().as_ref() == Some(&key);
        if shown {
            self.overview.memory.reading = false;
        }
        let Ok(notes) = answer else {
            if shown {
                self.overview.memory.failed = true;
                self.follow_notes(cx);
            }
            return;
        };
        let got = !notes.texts.is_empty();
        self.keep_notes(&key, &session, notes, false, cx);
        if !shown {
            return;
        }
        self.overview.memory.failed = false;
        let Some(kept) = self.overview.notes.get(&key) else { return };
        // (One the box can't send is asked for once, not again and again.)
        if asked && !got {
            return;
        }
        let Some(texts) = self.texts_to_read(kept) else { return };
        let known = Some(kept.revision.clone());
        self.ask_notes(key, session, known, Some(texts), cx);
    }

    pub(super) fn keep_notes(&mut self, key: &(String, String), session: &str, notes: Notes, older: bool, cx: &mut Context<Self>) {
        let shown = self.page_key().as_ref() == Some(key);
        let settled = !shown || self.overview.tab != overview::Tab::Memory || (notes.notes.is_some() && std::mem::take(&mut self.overview.memory.settled));
        let mut kept = match self.overview.notes.remove(key) {
            Some(kept) if kept.session == session && kept.older == older => kept,
            _ => Kept::new(session.to_owned(), older),
        };
        kept.take(notes, settled, |file| self.has_draft(&FileKey { owner: key.clone(), session: session.to_owned(), file: file.to_owned() }, cx));
        self.overview.notes.insert(key.clone(), kept);
    }

    // COMPAT(2027-06-22): goes with `Notes::of_page`.
    /// The notes an older computer said on the bot's page, or that it says them on their own now.
    pub(super) fn took_page_notes(&mut self, key: &(String, String), session: &str, notes: Option<kuvo_box::bots::PageSection>, cx: &mut Context<Self>) {
        match notes {
            Some(section) => {
                self.tasks.remove("read-notes");
                self.tasks.remove("notes-again");
                let memory = &mut self.overview.memory;
                (memory.reading, memory.failed) = (false, false);
                let notes = Notes::of_page(&section);
                // (One that's gone isn't asked for again each time.)
                if memory.wanted.as_ref().is_some_and(|wanted| !notes.texts.iter().any(|text| &text.file == wanted)) {
                    memory.wanted = None;
                }
                self.keep_notes(key, session, notes, true, cx);
            }
            None => {
                self.overview.memory.wanted = None;
                if let Some(kept) = self.overview.notes.get_mut(key).filter(|kept| kept.older) {
                    kept.older = false;
                    self.read_notes(cx);
                }
            }
        }
    }

    /// Its computer is there again: what couldn't be saved then can be now.
    pub(super) fn notes_back(&mut self) {
        let Some(key) = self.page_key() else { return };
        for (_, draft) in self.memory_drafts.iter_mut().filter(|(file, _)| file.owner == key) {
            draft.lost = false;
        }
    }

    /// A read that failed is tried again by itself while its page is open.
    fn follow_notes(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return;
        }
        let key = self.page_key();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AGAIN).await;
            this.update(cx, |this, cx| {
                this.tasks.remove("notes-again");
                if key == this.page_key() && this.overview.memory.failed {
                    if this.overview.failed && this.snapshot().is_some() {
                        this.read_overview(cx);
                    }
                    this.want_notes(cx);
                }
            })
            .ok();
        });
        self.tasks.insert("notes-again".into(), task);
    }

    /// The tab was picked: the notes in their own order again, and what changed since is read.
    pub(super) fn show_notes(&mut self, cx: &mut Context<Self>) {
        self.overview.memory.settled = true;
        if let Some(kept) = self.page_key().and_then(|key| self.overview.notes.get_mut(&key)) {
            kept.settle();
        }
        self.read_notes(cx);
    }

    // MARK: Open notes

    /// What the tab shows, under its line.
    pub(super) fn memory_items(&self, cx: &App) -> Vec<Item> {
        let (memory, away) = (&self.overview.memory, self.unreached());
        let Some(kept) = self.kept_notes() else {
            let tab = overview::Tab::Memory;
            // (An older computer turns the first read down, and says them with the page beside it.)
            return vec![if !away && memory.failed && self.snapshot().is_some() {
                let words = match self.owner() {
                    Some(owner) => format!("{} is connected but didn’t answer. Kuvo keeps trying.", computer_name(&owner.computer)),
                    None => "Kuvo keeps trying.".to_owned(),
                };
                Item::NotRead { tab, words, retrying: memory.reading }
            } else if !away && memory.reading && !self.overview.unanswered {
                Item::Loading(tab)
            } else {
                self.unread(tab)
            }];
        };
        let mut items = Vec::new();
        if !away && if kept.older { self.overview.failed } else { memory.failed } {
            items.push(Item::Failed { key: "memory-stale".into(), words: "Couldn’t refresh memory.".into() });
        }
        if let Some(words) = kept.failed.clone() {
            items.push(Item::Failed { key: "memory-partial".into(), words });
        }
        if kept.notes.is_empty() {
            if kept.failed.is_none() {
                items.push(Item::NoNotes);
            }
            return items;
        }
        for always in [true, false] {
            let notes: Vec<_> = kept.notes.iter().filter(|note| note.always == always).collect();
            if !notes.is_empty() {
                items.push(Item::NotesHeading { always, count: if always { 0 } else { notes.len() } });
            }
            for note in notes {
                let open = memory.open.contains(&note.file);
                let editing = memory.editing.as_ref() == Some(&note.file);
                items.push(Item::MemoryNote { note: Box::new(note.clone()), open, editing, draft: self.has_memory_draft(&note.file, cx) });
                if open {
                    items.push(Item::NoteBody { file: note.file.clone(), body: self.note_body(&note.file) });
                }
            }
        }
        items
    }

    /// Before the page is drawn from them.
    pub(super) fn sync_memory(&mut self, cx: &mut Context<Self>) {
        if self.overview.memory.editing.as_ref().is_some_and(|file| self.kept_notes().is_some_and(|kept| kept.note(file).is_none())) {
            self.leave_note(cx);
        }
        let memory = &self.overview.memory;
        if !memory.touched && memory.open.is_empty()
            && let Some([only]) = self.kept_notes().map(|kept| kept.notes.as_slice())
            && only.failed.is_none()
        {
            self.overview.memory.open = vec![only.file.clone()];
        }
        let read: Vec<String> = self.read_texts().map(|(row, _)| row.to_owned()).collect();
        self.selection.set_rows(read.iter().map(String::as_str));
    }

    /// The open notes whose words are shown to read, in the page's order.
    fn reading_notes(&self) -> impl Iterator<Item = (&str, &Text)> {
        let memory = &self.overview.memory;
        let shown = self.overview.tab == overview::Tab::Memory;
        self.kept_notes().filter(|_| shown).into_iter().flat_map(|kept| kept.notes.iter().filter_map(|note| Some((note.file.as_str(), kept.texts.get(&note.file)?))))
            .filter(|(file, _)| memory.open.iter().any(|open| open == file) && memory.editing.as_deref() != Some(file))
    }

    /// The texts on the page, by their rows: the job, or the open notes.
    fn read_texts(&self) -> impl Iterator<Item = (&str, &[Block])> {
        let job = (self.overview.tab == overview::Tab::Job && !self.overview.job.editing).then(|| ("job", &*self.overview.job.blocks));
        job.into_iter().chain(self.reading_notes().map(|(file, text)| (file, &*text.blocks)))
    }

    pub fn toggle_note(&mut self, file: &str, cx: &mut Context<Self>) {
        let memory = &mut self.overview.memory;
        if memory.editing.as_deref() == Some(file) {
            return;
        }
        memory.touched = true;
        match memory.open.iter().position(|open| open == file) {
            Some(ix) => {
                memory.open.remove(ix);
            }
            None => self.open_note(file, cx),
        }
        self.rebuild(cx);
    }

    fn open_note(&mut self, file: &str, cx: &mut Context<Self>) {
        self.overview.memory.touched = true;
        if self.overview.memory.open.iter().any(|open| open == file) {
            return;
        }
        let Some(kept) = self.kept_notes() else { return };
        let (older, here) = (kept.older, kept.texts.contains_key(file));
        if older {
            // (It says one note's words at a time.)
            self.leave_note(cx);
            self.overview.memory.open.clear();
        }
        self.overview.memory.open.push(file.to_owned());
        if here {
            return;
        }
        if older {
            self.overview.memory.wanted = Some(file.to_owned());
            self.read_overview(cx);
        } else if !self.overview.memory.reading {
            self.read_notes(cx);
        }
    }

    /// A link from one note to another: opened, and in view.
    pub fn follow_note(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(file) = named(link).filter(|file| self.shown_note(file).is_some()) else { return };
        self.open_note(&file, cx);
        self.rebuild(cx);
        if let Some(ix) = self.items.iter().position(|item| matches!(item, Item::MemoryNote { note, .. } if note.file == file)) {
            self.list.scroll_to(gpui::ListOffset { item_ix: ix, offset_in_item: px(0.) });
            // (Under the tab line, which stays over it.)
            self.list.scroll_by(-page::tab_line());
        }
    }

    pub(super) fn note_body(&self, file: &str) -> NoteBody {
        if self.overview.memory.editing.as_deref() == Some(file) {
            return NoteBody::Editing;
        }
        let Some(kept) = self.kept_notes() else { return NoteBody::Coming };
        if let Some(text) = kept.texts.get(file) {
            return NoteBody::Read(text.revision.clone());
        }
        if self.unreached() {
            let computer = self.owner().map(|owner| computer_name(&owner.computer).to_owned()).unwrap_or_default();
            let back = if self.reach() == overview::Reach::Away { "back" } else { "awake" };
            return NoteBody::Away(format!("The rest of this note is on {computer}. It shows when that’s {back}."));
        }
        let failed = if kept.older { self.overview.failed } else { self.overview.memory.failed };
        if failed { NoteBody::Away("Couldn’t read the rest of this note. Kuvo tries again by itself.".into()) } else { NoteBody::Coming }
    }

    pub(super) fn copy_note(&self, file: &str, cx: &mut App) {
        if let Some(text) = self.kept_notes().and_then(|kept| kept.texts.get(file)) {
            selection::copy_to_clipboard(text.text.clone(), cx);
        }
    }

    /// In the side panel of the bot's chat, where files are read.
    pub(super) fn open_note_file(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(bot) = self.bot() {
            cx.emit(BotsEvent::File { bot: bot.id.clone(), session: bot.session.clone(), path });
        }
    }

    /// Where a note is on the bot's computer.
    pub(super) fn note_path(&self, file: &str) -> Option<String> {
        Some(format!("{}/{file}", self.kept_notes()?.folder.as_ref()?.trim_end_matches(['/', '\\'])))
    }

    // MARK: Editing

    fn memory_key(&self, file: &str) -> Option<FileKey> {
        Some(FileKey { owner: self.page_key()?, session: self.shown_session()?, file: file.to_owned() })
    }

    fn has_draft(&self, key: &FileKey, cx: &App) -> bool {
        // After a restart, only a note that's being edited has fields.
        match self.memory_drafts.get(key) {
            Some(draft) => draft.changed(cx),
            None => unsent::has_draft_under(&key.prefix(), cx) || unsent::has_draft_under(&key.summary_prefix(), cx),
        }
    }

    pub(super) fn has_memory_draft(&self, file: &str, cx: &App) -> bool {
        self.memory_key(file).is_some_and(|key| self.has_draft(&key, cx))
    }

    /// The one being edited.
    pub(super) fn memory_draft(&self) -> Option<&MemoryDraft> {
        self.memory_drafts.get(&self.memory_key(self.overview.memory.editing.as_deref()?)?)
    }

    /// Writes `words` in the note being edited, for shots.
    #[cfg(feature = "stand-in")]
    pub fn write_note(&mut self, words: &str, cx: &mut Context<Self>) {
        if let Some(field) = self.memory_draft().map(|draft| draft.field.clone()) {
            field.update(cx, |field, cx| field.set_text(words, cx));
        }
    }

    /// What's written in the note being edited, for tests.
    #[cfg(feature = "stand-in")]
    pub fn note_words(&self, cx: &App) -> Option<String> {
        Some(self.memory_draft()?.words(cx).text)
    }

    pub(super) fn can_edit_note(&self, file: &str) -> bool {
        !self.read_only()
            && self.kept_notes().is_some_and(|kept| {
                kept.note(file).is_some_and(|note| note.failed.is_none() && !note.revision.is_empty() && kept.texts.get(file).is_some_and(|text| text.revision == note.revision))
            })
    }

    pub fn edit_note(&mut self, file: &str, cx: &mut Context<Self>) {
        if self.overview.memory.editing.as_deref() == Some(file) || !self.can_edit_note(file) {
            return;
        }
        let Some(key) = self.memory_key(file) else { return };
        self.leave_note(cx);
        if !self.memory_drafts.contains_key(&key)
            && let Some(kept) = self.kept_notes()
            && let (Some(note), Some(text)) = (kept.note(file), kept.texts.get(file))
        {
            let words = NoteWords { text: text.text.clone(), summary: note.summary.clone() };
            let draft = Self::begin(&key, words, text.revision.clone(), cx);
            self.memory_drafts.insert(key.clone(), draft);
        }
        self.start_editing(&key, cx);
    }

    /// Fields for a note's words, with what was written of it before a restart.
    fn begin(key: &FileKey, words: NoteWords, revision: String, cx: &mut Context<Self>) -> MemoryDraft {
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().tab_stop().multi_line(4, 24).markdown_source().submits_on_enter(false);
            field.set_text_at_start(words.text, cx);
            field
        });
        let summary = words.summary.map(|text| {
            cx.new(|cx| {
                let mut field = TextField::new(cx).in_frame().tab_stop().multi_line(1, 3);
                field.set_text_at_start(text, cx);
                field
            })
        });
        // (As the fields have them: what they'd put another way isn't a change.)
        let mut draft = MemoryDraft { field, summary, original: NoteWords::default(), known: true, revision, error: None, lost: false, conflict: None, _changed: Vec::new() };
        draft.original = draft.words(cx);
        let (prefix, summary_prefix) = (key.prefix(), key.summary_prefix());
        let (text, said) = (unsent::draft_under(&prefix, cx), unsent::draft_under(&summary_prefix, cx));
        // The words and the summary were begun from the same revision.
        if let Some(since) = text.as_ref().or(said.as_ref()).map(|(since, _)| since.clone()) {
            for (field, kept) in [(Some(&draft.field), text), (draft.summary.as_ref(), said)] {
                if let (Some(field), Some((_, kept))) = (field, kept) {
                    field.update(cx, |field, cx| field.set_text_at_start(kept.words, cx));
                }
            }
            if draft.changed(cx) {
                draft.known = since == draft.revision;
                draft.revision = since;
            } else {
                // The last save may have completed after the window closed.
                unsent::keep_draft(prefix + &since, None, cx);
                unsent::keep_draft(summary_prefix + &since, None, cx);
            }
        }
        draft._changed = std::iter::once(&draft.field)
            .chain(&draft.summary)
            .map(|field| {
                let key = key.clone();
                cx.subscribe(field, move |this: &mut Self, field, event: &TextFieldEvent, cx| this.note_typed(&key, &field, event, cx))
            })
            .collect();
        draft
    }

    fn note_typed(&mut self, key: &FileKey, field: &Entity<TextField>, event: &TextFieldEvent, cx: &mut Context<Self>) {
        let Some(draft) = self.memory_drafts.get(key) else { return };
        match event {
            TextFieldEvent::Changed => draft.keep(key, cx),
            // From the summary, Return goes on to the note.
            TextFieldEvent::Submit(_) if draft.summary.as_ref() == Some(field) => self.wants_focus = Some(draft.field.focus_handle(cx)),
            TextFieldEvent::Cancel if !draft.changed(cx) && draft.conflict.is_none() => {
                self.leave_note(cx);
                self.wants_focus = Some(self.focus.clone());
                self.rebuild(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn start_editing(&mut self, key: &FileKey, cx: &mut Context<Self>) {
        let Some(draft) = self.memory_drafts.get(key) else { return };
        self.wants_focus = Some(draft.field.focus_handle(cx));
        let memory = &mut self.overview.memory;
        memory.touched = true;
        if !memory.open.contains(&key.file) {
            memory.open.push(key.file.clone());
        }
        memory.editing = Some(key.file.clone());
        self.rebuild(cx);
    }

    /// Away from the note being edited: what was written stays, as its draft.
    pub(super) fn leave_note(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.overview.memory.editing.take().and_then(|file| self.memory_key(&file)) else { return };
        if self.memory_drafts.get(&key).is_some_and(|draft| !draft.changed(cx)) {
            self.memory_drafts.remove(&key);
        }
    }

    pub fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.overview.memory.editing.as_deref().and_then(|file| self.memory_key(file)) else { return };
        let bot = key.owner.1.clone();
        if self.read_only() || self.change_pending(&bot) {
            return;
        }
        let older = self.kept_notes().is_some_and(|kept| kept.older);
        let Some(draft) = self.memory_drafts.get_mut(&key).filter(|draft| draft.conflict.is_none()) else { return };
        if !draft.changed(cx) {
            return;
        }
        (draft.error, draft.lost) = (None, false);
        let words = draft.words(cx);
        let save = NoteSave { file: key.file.clone(), revision: draft.revision.clone(), words: words.clone(), base: draft.known.then(|| draft.original.clone()) };
        draft.lock(true, cx);
        let busy = format!("{bot}/memory");
        self.set_busy(&busy, "Saving…");
        let there = bot.clone();
        self.run_awake(
            &there,
            self.owner_client(),
            busy.clone(),
            move |client| {
                let came = if older {
                    client.save_note_on_page(&bot, &save).map(|()| Came::OnPage(words))
                } else {
                    client.save_note(&bot, &save).map(|saved| match saved {
                        NoteSaved::Done { note, text } => Came::Saved(note, text),
                        NoteSaved::Changed(changed) => Came::Changed(changed),
                    })
                };
                came.unwrap_or_else(|error| match error {
                    kuvo_box::Error::Unreachable(_) | kuvo_box::Error::NotRunning(_) => Came::Lost,
                    error => Came::Refused(error.to_string()),
                })
            },
            move |this, came, cx| {
                this.done(&busy);
                this.note_came(key, came, cx);
            },
            cx,
        );
        self.rebuild(cx);
    }

    fn note_came(&mut self, key: FileKey, came: Came, cx: &mut Context<Self>) {
        let kept = self.overview.notes.get_mut(&key.owner).filter(|kept| kept.session == key.session);
        match came {
            Came::Saved(note, text) => {
                if let Some(kept) = kept {
                    kept.put(note, text);
                }
            }
            Came::OnPage(words) => {
                // What was saved is there to read; its new revision comes with the page.
                if let Some(kept) = kept
                    && let Some(note) = kept.note(&key.file).cloned()
                {
                    kept.put(Note { revision: String::new(), ..note }, words.text);
                }
                if self.page_key().as_ref() == Some(&key.owner) {
                    self.overview.memory.wanted = Some(key.file.clone());
                    self.read_overview(cx);
                }
            }
            came => {
                let Some(draft) = self.memory_drafts.get_mut(&key) else { return };
                draft.lock(false, cx);
                match came {
                    Came::Changed(changed) => draft.conflict = Some(changed),
                    Came::Refused(words) => draft.error = Some(words),
                    _ => draft.lost = true,
                }
                return;
            }
        }
        if let Some(draft) = self.memory_drafts.remove(&key) {
            draft.forget(&key, cx);
        }
        if self.page_key().as_ref() == Some(&key.owner) && self.overview.memory.editing.as_ref() == Some(&key.file) {
            self.overview.memory.editing = None;
            self.wants_focus = Some(self.focus.clone());
        }
    }

    /// Out of the edit: what was written goes, with a way back.
    pub fn cancel_note(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.overview.memory.editing.as_deref().and_then(|file| self.memory_key(file)) else { return };
        if self.memory_drafts.get(&key).is_some_and(|draft| draft.changed(cx)) {
            self.let_go(key, None, cx);
        } else {
            self.leave_note(cx);
        }
        self.wants_focus = Some(self.focus.clone());
        self.rebuild(cx);
    }

    fn let_go(&mut self, key: FileKey, row: Option<(usize, Note)>, cx: &mut Context<Self>) {
        self.overview.memory.editing = None;
        let Some(draft) = self.memory_drafts.remove(&key) else { return };
        draft.forget(&key, cx);
        self.toast("Changes discarded", Undone::Draft { key, draft: Box::new(draft), row }, cx);
    }

    /// The bot's version of the note, and what was written goes, with a way back.
    pub(super) fn keep_theirs(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.overview.memory.editing.as_deref().and_then(|file| self.memory_key(file)) else { return };
        let Some(changed) = self.memory_drafts.get_mut(&key).and_then(|draft| draft.conflict.take()) else { return };
        let mut row = None;
        if let Some(kept) = self.overview.notes.get_mut(&key.owner) {
            match changed.note {
                Some(note) => kept.put(note, changed.text),
                None => {
                    if let Some(ix) = kept.notes.iter().position(|note| note.file == key.file) {
                        row = Some((ix, kept.notes.remove(ix)));
                        kept.texts.remove(&key.file);
                    }
                }
            }
        }
        self.let_go(key, row, cx);
        self.wants_focus = Some(self.focus.clone());
        self.rebuild(cx);
    }

    /// What was written, over the bot's version (or as a new note, where it removed that).
    pub(super) fn save_mine(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.overview.memory.editing.as_deref().and_then(|file| self.memory_key(file)) else { return };
        let Some(draft) = self.memory_drafts.get_mut(&key) else { return };
        let Some(changed) = draft.conflict.take() else { return };
        // It's written from theirs now: a change of the bot's after this one is asked about too.
        draft.forget(&key, cx);
        match changed.note {
            Some(note) => {
                draft.original = NoteWords { text: changed.text, summary: note.summary };
                draft.revision = note.revision;
                draft.known = true;
            }
            None => (draft.revision, draft.known) = (String::new(), false),
        }
        draft.keep(&key, cx);
        self.save_note(cx);
    }

    // MARK: Undo

    pub(super) fn toast(&mut self, words: impl Into<String>, undone: Undone, cx: &mut Context<Self>) {
        let id = self.toasted.as_ref().map_or(0, |toast| toast.id) + 1;
        self.toasted = Some(Toasted { id, words: words.into(), undone });
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(kuvo_ui::TOAST_STAYS).await;
            this.update(cx, |this, cx| {
                this.toasted = None;
                cx.notify();
            })
            .ok();
        });
        self.tasks.insert("toast".into(), task);
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        self.tasks.remove("toast");
        let Some(Toasted { undone, .. }) = self.toasted.take() else { return };
        match undone {
            Undone::Draft { key, draft, row } => {
                self.leave_note(cx);
                if let Some((ix, note)) = row
                    && let Some(kept) = self.overview.notes.get_mut(&key.owner)
                    && kept.note(&note.file).is_none()
                {
                    kept.notes.insert(ix.min(kept.notes.len()), note);
                }
                draft.keep(&key, cx);
                self.memory_drafts.insert(key.clone(), *draft);
                self.overview.tab = overview::Tab::Memory;
                self.start_editing(&key, cx);
            }
            Undone::Job(text) => self.job_again(text, cx),
        }
    }

    // MARK: Selecting

    /// The page's texts, as they're copied.
    fn text_units(&self) -> Vec<(String, Vec<Unit>)> {
        self.read_texts().map(|(row, blocks)| (row.to_owned(), markdown::block_units(blocks, &[]))).collect()
    }

    fn copied(&self) -> String {
        self.selection.clipboard_text(&self.text_units(), |(file, _)| file, |(_, units)| units.clone())
    }
}

impl crate::composer::dock::Transcript for BotsView {
    fn selection(&self) -> &SelectionState {
        &self.selection
    }

    fn copy(&mut self, _: &selection::Copy, _: &mut gpui::Window, cx: &mut Context<Self>) {
        selection::copy_to_clipboard(self.copied(), cx);
    }

    fn select_all(&mut self, _: &selection::SelectAll, _: &mut gpui::Window, cx: &mut Context<Self>) {
        let open = self.text_units();
        if let (Some((first, _)), Some((last, _))) = (open.first(), open.last()) {
            self.selection.select_all(first, last);
            cx.notify();
        }
    }

    fn menu(view: &Entity<Self>, _: &mut gpui::Window, cx: &mut App) -> Entity<kuvo_ui::menu::Menu> {
        use kuvo_ui::menu::{Menu, MenuEntry};
        let selected = !view.read(cx).selection.is_empty();
        let (copied, all) = (view.clone(), view.clone());
        cx.new(|cx| {
            Menu::new(cx)
                .entry(MenuEntry::new("Copy").shortcut(selection::COPY_KEYS).disabled(!selected).on_select(move |_, cx| {
                    let text = copied.read(cx).copied();
                    selection::copy_to_clipboard(text, cx);
                }))
                .entry(MenuEntry::new("Select All").shortcut(selection::SELECT_ALL_KEYS).on_select(move |window, cx| {
                    all.update(cx, |this, cx| crate::composer::dock::Transcript::select_all(this, &selection::SelectAll, window, cx));
                }))
        })
    }
}
