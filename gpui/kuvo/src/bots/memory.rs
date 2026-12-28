//! A bot's notes on its page (Memory): what's read of them, which are open, and the one being
//! edited. The box says the notes, and puts a save together with what the bot wrote meanwhile
//! (`bots.memory`). Here, the words being written stay with the note they were begun from until
//! the owner takes them: a late read never moves a draft onto someone else's text, and nothing but
//! the person's own Cancel lets one go.
use std::{sync::Arc, time::Duration};

use super::*;
use crate::unsent;
use kuvo_box::bot_memory::{Note, NoteChanged, NoteRemoved, NoteSave, NoteSaved, NoteText, NoteWords, Notes, Texts};
use kuvo_ui::{
    markdown::{self, Block},
    selection::{self, SelectionState, Unit},
};

/// How long after a read that failed it's tried again by itself.
const AGAIN: Duration = Duration::from_secs(30);
/// The most notes whose texts are asked for at once.
const ASKED: usize = 40;
/// More notes than this are looked through with a field.
const FEW: usize = 7;
/// How much of what a note says is sure to be seen in its row.
const SAID: usize = 100;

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
    /// Its words alone, to look through.
    plain: String,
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
        let plain = markdown::block_units(&blocks, &[]).iter().flat_map(|unit| unit.text.split_whitespace()).collect::<Vec<_>>().join(" ");
        self.texts.insert(file, Text { revision, text, blocks: blocks.into(), plain });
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

    /// Takes a note out: where it was, and its words.
    fn take_out(&mut self, file: &str) -> Option<(usize, Note, Option<NoteText>)> {
        let ix = self.notes.iter().position(|note| note.file == file)?;
        self.order.retain(|other| other != file);
        let text = self.texts.remove(file).map(|text| NoteText { file: file.to_owned(), text: text.text, revision: text.revision });
        Some((ix, self.notes.remove(ix), text))
    }

    /// Puts one back where it was, unless it's there.
    fn put_back(&mut self, ix: usize, note: Note, text: Option<NoteText>) {
        if self.note(&note.file).is_some() {
            return;
        }
        self.order.insert(ix.min(self.order.len()), note.file.clone());
        self.notes.insert(ix.min(self.notes.len()), note);
        if let Some(text) = text {
            self.keep_text(text);
        }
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
    /// The find field was opened where there's no room for it beside the tab line's words.
    pub finding: bool,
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

/// Where `looked_for` (lowercase) first is in `words`, whatever its capitals.
fn found_in(words: &str, looked_for: &str) -> Option<std::ops::Range<usize>> {
    words.char_indices().find_map(|(start, _)| {
        let mut left = looked_for.chars();
        for (at, c) in words[start..].char_indices() {
            if c.to_lowercase().any(|c| left.next() != Some(c)) {
                return None;
            }
            if left.as_str().is_empty() {
                return Some(start..start + at + c.len_utf8());
            }
        }
        None
    })
}

/// What a row says of a note found by its text: the words around it.
fn around(words: &str, found: std::ops::Range<usize>) -> (String, std::ops::Range<usize>) {
    const BEFORE: usize = 40;
    const AFTER: usize = 120;
    let from = words[..found.start].char_indices().rev().take(BEFORE).last().map_or(found.start, |(at, _)| at);
    // (From a whole word on, and to one.)
    let from = if from == 0 { 0 } else { words[from..found.start].find(' ').map_or(found.start, |space| from + space + 1) };
    let to = words[found.end..].char_indices().nth(AFTER).map_or(words.len(), |(at, _)| found.end + at);
    let to = if to == words.len() { to } else { words[found.end..to].rfind(' ').map_or(to, |space| found.end + space) };
    let (before, after) = (if from > 0 { "…" } else { "" }, if to < words.len() { "…" } else { "" });
    let start = before.len() + found.start - from;
    (format!("{before}{}{after}", &words[from..to]), start..start + found.len())
}

/// A note on its way to its computer's trash, or back.
pub(super) struct Removal {
    key: FileKey,
    client: BoxClient,
    ix: usize,
    note: Note,
    text: Option<NoteText>,
    stage: Stage,
    /// Its computer said it's in its trash, or the notes read since are without it.
    confirmed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Going,
    /// Undo was pressed before its computer answered.
    TurnedBack,
    Gone,
    Returning,
    /// The connection broke as it went: whether it did shows as the notes are read next.
    Unsure,
}

/// What Undo puts back.
pub(super) enum Undone {
    /// Removed notes, by their removals' IDs.
    Notes(Vec<String>),
    /// Words let go of: with the note they were for, where the bot removed that.
    Draft { key: FileKey, draft: Box<MemoryDraft>, row: Option<(usize, Note)> },
    /// What was written of the job, and from which.
    Job { text: String, base: Option<String> },
}

/// What was just done, over the page's foot.
pub(super) struct Toasted {
    pub id: u64,
    pub words: String,
    undone: Option<Undone>,
}

impl Toasted {
    pub fn has_undo(&self) -> bool {
        self.undone.is_some()
    }

    /// Its way back leads to the note's own computer, whichever bot is shown by then.
    pub fn stays(&self) -> bool {
        matches!(self.undone, Some(Undone::Notes(_)))
    }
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

    pub(super) fn keep_notes(&mut self, key: &(String, String), session: &str, mut notes: Notes, older: bool, cx: &mut Context<Self>) {
        // (A list read before a removal got there, or before it's undone, doesn't know of it.)
        let stage = |file: &str| self.removals.values().find(|removal| &removal.key.owner == key && removal.key.file == file).map(|removal| removal.stage);
        if let Some(said) = &mut notes.notes {
            said.retain(|note| stage(&note.file) != Some(Stage::Going));
        }
        let shown = self.page_key().as_ref() == Some(key);
        let settled = !shown || self.overview.tab != overview::Tab::Memory || (notes.notes.is_some() && std::mem::take(&mut self.overview.memory.settled));
        let mut kept = match self.overview.notes.remove(key) {
            Some(kept) if kept.session == session && kept.older == older => kept,
            _ => Kept::new(session.to_owned(), older),
        };
        kept.take(notes, settled, |file| {
            matches!(stage(file), Some(Stage::TurnedBack | Stage::Returning)) || self.has_draft(&FileKey { owner: key.clone(), session: session.to_owned(), file: file.to_owned() }, cx)
        });
        self.overview.notes.insert(key.clone(), kept);
        self.settle_unsure(key, cx);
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
        let row = |note: &Note, found, items: &mut Vec<Item>| {
            let open = memory.open.contains(&note.file);
            let editing = memory.editing.as_ref() == Some(&note.file);
            items.push(Item::MemoryNote { note: Box::new(note.clone()), open, editing, draft: self.has_memory_draft(&note.file, cx), found });
            if open {
                items.push(Item::NoteBody { file: note.file.clone(), body: self.note_body(&note.file) });
            }
        };
        let looked_for = self.looked_for(cx);
        if !looked_for.is_empty() {
            let before = items.len();
            for note in &kept.notes {
                let (says, plain) = (note.says(), kept.texts.get(&note.file).map(|text| text.plain.as_str()).unwrap_or_default());
                let found = match (found_in(says, &looked_for), found_in(plain, &looked_for)) {
                    (Some(at), _) if at.end <= SAID => Some((says.to_owned(), at)),
                    (Some(at), _) => Some(around(says, at)),
                    _ if found_in(&note.title, &looked_for).is_some() => None,
                    (None, Some(at)) => Some(around(plain, at)),
                    // (One being written stays, whatever it says by now.)
                    (None, None) if memory.editing.as_ref() == Some(&note.file) => None,
                    (None, None) => continue,
                };
                row(note, found, &mut items);
            }
            let (words, all) = self.looked_through(kept);
            if items.len() == before {
                items.push(Item::NothingFound { looked_for: self.find.read(cx).text().trim().to_owned(), words });
            } else if !all {
                items.push(Item::Note { key: "memory-found-partly".into(), words, busy: false });
            }
            return items;
        }
        for always in [true, false] {
            let notes: Vec<_> = kept.notes.iter().filter(|note| note.always == always).collect();
            if !notes.is_empty() {
                items.push(Item::NotesHeading { always, count: if always { 0 } else { notes.len() } });
            }
            for note in notes {
                row(note, None, &mut items);
            }
        }
        items
    }

    // MARK: Finding

    /// What's looked for in the notes, in lowercase; empty: nothing.
    fn looked_for(&self, cx: &App) -> String {
        self.find.read(cx).text().trim().to_lowercase()
    }

    /// Whether there's a field to look through them with.
    pub(super) fn can_find(&self, cx: &App) -> bool {
        self.kept_notes().is_some_and(|kept| kept.notes.len() > FEW || !kept.notes.is_empty() && !self.find.read(cx).text().is_empty())
    }

    /// What was looked through, and whether that's all there is.
    fn looked_through(&self, kept: &Kept) -> (String, bool) {
        let count = kept.notes.len();
        if kept.older {
            return (format!("Kuvo looked through the names of all {count} notes, not their text."), false);
        }
        let unread = kept.notes.iter().filter(|note| !kept.texts.contains_key(&note.file)).count();
        if unread == 0 {
            return (format!("Kuvo looked through all {count} notes, their text too."), true);
        }
        let of = if unread == 1 { "one note".to_owned() } else { format!("{unread} notes") };
        let why = if self.overview.memory.reading { "is still being read" } else { "couldn’t be looked through" };
        (format!("The text of {of} {why}."), false)
    }

    pub(super) fn find_key(&mut self, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Changed => self.rebuild(cx),
            TextFieldEvent::Cancel => self.find_nothing(cx),
            TextFieldEvent::Submit(_) => {}
        }
    }

    /// All notes again.
    pub(super) fn find_nothing(&mut self, cx: &mut Context<Self>) {
        self.overview.memory.finding = false;
        self.find.update(cx, |field, cx| field.set_text("", cx));
        self.wants_focus = Some(self.focus.clone());
        self.rebuild(cx);
    }

    pub(super) fn start_finding(&mut self, cx: &mut Context<Self>) {
        self.overview.memory.finding = true;
        self.wants_focus = Some(self.find.focus_handle(cx));
        cx.notify();
    }

    /// Looks for `words`, for shots.
    #[cfg(feature = "stand-in")]
    pub fn look_for(&mut self, words: &str, cx: &mut Context<Self>) {
        self.find.update(cx, |field, cx| field.set_text(words, cx));
        self.rebuild(cx);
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
        if !self.items.iter().any(|item| matches!(item, Item::MemoryNote { note, .. } if note.file == file)) {
            self.find_nothing(cx);
        }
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
            && !self.memory_key(file).is_some_and(|key| self.removals.values().any(|removal| removal.key == key && matches!(removal.stage, Stage::TurnedBack | Stage::Returning)))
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
            let mut field = TextField::new(cx).in_frame().multi_line(4, 24).markdown_source().submits_on_enter(false);
            field.set_text_at_start(words.text, cx);
            field
        });
        let summary = words.summary.map(|text| {
            cx.new(|cx| {
                let mut field = TextField::new(cx).in_frame().multi_line(1, 3);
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
        self.run_there(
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
            |_| Came::Lost,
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
        self.toast("Changes discarded", Some(Undone::Draft { key, draft: Box::new(draft), row }), cx);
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

    // MARK: Removing

    /// A bot always has its main notes. An older computer has no way back for one it removes.
    pub(super) fn can_remove_note(&self, file: &str) -> bool {
        self.can_edit_note(file) && self.kept_notes().is_some_and(|kept| !kept.older && kept.note(file).is_some_and(|note| !note.always))
    }

    /// Removes a note at once, with a way back. What was being written of it stays its draft.
    pub fn remove_note(&mut self, file: &str, cx: &mut Context<Self>) {
        if !self.can_remove_note(file) || self.overview.memory.editing.as_deref() == Some(file) {
            return;
        }
        let Some(key) = self.memory_key(file) else { return };
        let Some((ix, note, text)) = self.overview.notes.get_mut(&key.owner).and_then(|kept| kept.take_out(file)) else { return };
        self.overview.memory.open.retain(|open| open != file);
        self.overview.memory.touched = true;
        // (Those whose Undo went are only in the trash by now.)
        let undoable = self.undoable();
        self.removals.retain(|id, removal| removal.key != key && (removal.stage != Stage::Gone || undoable.contains(id)));
        // (An ID of a send's, with only what a folder's name takes.)
        let (id, client, bot) = (BoxClient::new_id().replace('_', "-"), self.owner_client(), key.owner.1.clone());
        let (asked, revision, removed, of) = (id.clone(), note.revision.clone(), key.file.clone(), bot.clone());
        self.removals.insert(id.clone(), Removal { key, client: client.clone(), ix, note, text, stage: Stage::Going, confirmed: false });
        self.toast_removed(&id, cx);
        self.run_there(&bot, client, format!("remove/{id}"), move |client| client.remove_note(&of, &removed, &revision, &asked), Err, move |this, came, cx| this.removal_came(id, came, cx), cx);
        self.wants_focus = Some(self.focus.clone());
        self.rebuild(cx);
    }

    /// The removals the toast's Undo takes back.
    fn undoable(&self) -> Vec<String> {
        match &self.toasted {
            Some(Toasted { undone: Some(Undone::Notes(ids)), .. }) => ids.iter().filter(|id| self.removals.contains_key(*id)).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// "Removed “How we ship”", with Undo for the ones just before it too.
    fn toast_removed(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(title) = self.removals.get(id).map(|removal| removal.note.title.clone()) else { return };
        let mut ids = self.undoable();
        ids.retain(|other| other != id);
        ids.push(id.to_owned());
        let words = if ids.len() == 1 { format!("Removed “{title}”") } else { format!("Removed {} notes", ids.len()) };
        self.toast(words, Some(Undone::Notes(ids)), cx);
    }

    fn removal_came(&mut self, id: String, came: kuvo_box::Result<NoteRemoved>, cx: &mut Context<Self>) {
        let Some(removal) = self.removals.get_mut(&id) else { return };
        let turned_back = removal.stage == Stage::TurnedBack;
        let (key, title) = (removal.key.clone(), removal.note.title.clone());
        let lost = matches!(came, Err(kuvo_box::Error::Unreachable(_) | kuvo_box::Error::NotRunning(_)));
        let words = match came {
            Ok(NoteRemoved::Done) => {
                (removal.stage, removal.confirmed) = (Stage::Gone, true);
                if turned_back { self.send_back(id, cx) } else { self.read_notes_of(&key.owner, cx) }
                return;
            }
            Ok(NoteRemoved::Gone) => {
                self.removals.remove(&id);
                if let Some(kept) = self.overview.notes.get_mut(&key.owner) {
                    kept.take_out(&key.file);
                }
                format!("“{title}” was removed already")
            }
            Ok(NoteRemoved::Changed(changed)) => {
                self.return_to_list(&id);
                self.removals.remove(&id);
                if let (Some(kept), Some(note)) = (self.overview.notes.get_mut(&key.owner), changed.note) {
                    kept.put(note, changed.text);
                }
                changed.message
            }
            Err(_) if lost && turned_back => return self.send_back(id, cx),
            Err(_) if lost => {
                // It may have got there: the next read says, and a way back comes with it.
                removal.stage = Stage::Unsure;
                self.return_to_list(&id);
                format!("Couldn’t reach {}, so “{title}” may still be there", self.computer_of(&key.owner.1))
            }
            Err(error) => {
                self.return_to_list(&id);
                self.removals.remove(&id);
                match error {
                    kuvo_box::Error::NeedsUpdating { .. } => format!("{} can’t remove notes until its Kuvo is updated", capitalized(&self.computer_of(&key.owner.1))),
                    error => error.to_string(),
                }
            }
        };
        if !turned_back {
            self.toast(words, None, cx);
        }
        self.read_notes_of(&key.owner, cx);
    }

    fn computer_of(&self, bot: &str) -> String {
        self.listed_there(bot).map_or_else(|| crate::launch::HERE_IN_WORDS.to_owned(), |there| computer_name(&there.computer).to_owned())
    }

    fn read_notes_of(&mut self, owner: &(String, String), cx: &mut Context<Self>) {
        if self.page_key().as_ref() == Some(owner) {
            // (A read already on its way may be from before.)
            self.tasks.remove("read-notes");
            self.overview.memory.reading = false;
            self.read_notes(cx);
        }
    }

    /// The row of a note that's still there, or on its way back, where it was.
    fn return_to_list(&mut self, id: &str) {
        let Some(removal) = self.removals.get(id) else { return };
        if let Some(kept) = self.overview.notes.get_mut(&removal.key.owner).filter(|kept| kept.session == removal.key.session) {
            kept.put_back(removal.ix, removal.note.clone(), removal.text.clone());
        }
    }

    /// Its row is back at once, its file as soon as its computer has it there again.
    fn put_note_back(&mut self, id: String, cx: &mut Context<Self>) {
        self.return_to_list(&id);
        match self.removals.get_mut(&id) {
            Some(removal) if removal.stage == Stage::Going => removal.stage = Stage::TurnedBack,
            Some(removal) if removal.stage == Stage::Gone => self.send_back(id, cx),
            _ => {}
        }
    }

    fn send_back(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(removal) = self.removals.get_mut(&id) else { return };
        removal.stage = Stage::Returning;
        let (client, bot, asked) = (removal.client.clone(), removal.key.owner.1.clone(), id.clone());
        let of = bot.clone();
        self.run_there(&bot, client, format!("restore/{id}"), move |client| client.restore_note(&of, &asked), Err, move |this, came, cx| this.return_came(id, came, cx), cx);
    }

    fn return_came(&mut self, id: String, came: kuvo_box::Result<(Note, String)>, cx: &mut Context<Self>) {
        let Some(removal) = self.removals.get_mut(&id) else { return };
        let (key, title, confirmed) = (removal.key.clone(), removal.note.title.clone(), removal.confirmed);
        // (Never sent, where its computer didn't wake: it can still be put back.)
        let lost = matches!(&came, Err(error) if matches!(error, kuvo_box::Error::Unreachable(_) | kuvo_box::Error::NotRunning(_)) || kuvo_box::boxes::wake_failed(error));
        if lost {
            removal.stage = if confirmed { Stage::Gone } else { Stage::Unsure };
        } else {
            self.removals.remove(&id);
        }
        let kept = self.overview.notes.get_mut(&key.owner).filter(|kept| kept.session == key.session);
        match (came, kept) {
            (Ok((note, text)), Some(kept)) => kept.put(note, text),
            (Ok(_), None) => {}
            (Err(error), kept) => {
                // (The whole list is read again: another note may go by its name now.)
                if let Some(kept) = kept {
                    kept.revision.clear();
                    if confirmed {
                        kept.take_out(&key.file);
                    }
                }
                // It may never have gone: its row stays until the list says.
                if !confirmed {
                    return self.read_notes_of(&key.owner, cx);
                }
                if self.page_key().as_ref() == Some(&key.owner) {
                    self.overview.memory.open.retain(|open| open != &key.file);
                }
                if lost {
                    let words = format!("Couldn’t reach {} to put “{title}” back", self.computer_of(&key.owner.1));
                    self.toast(words, Some(Undone::Notes(vec![id])), cx);
                } else {
                    self.toast(error.to_string(), None, cx);
                }
            }
        }
        self.read_notes_of(&key.owner, cx);
    }

    /// The notes were read again after a removal nobody answered for: it's there, or it went.
    fn settle_unsure(&mut self, owner: &(String, String), cx: &mut Context<Self>) {
        let unsure: Vec<String> = self.removals.iter().filter(|(_, removal)| removal.stage == Stage::Unsure && &removal.key.owner == owner).map(|(id, _)| id.clone()).collect();
        for id in unsure {
            let (Some(removal), Some(kept)) = (self.removals.get_mut(&id), self.overview.notes.get_mut(owner)) else { continue };
            if kept.order.contains(&removal.key.file) {
                self.removals.remove(&id);
                continue;
            }
            (removal.stage, removal.confirmed) = (Stage::Gone, true);
            kept.take_out(&removal.key.file);
            self.toast_removed(&id, cx);
        }
    }

    // MARK: Undo

    pub(super) fn toast(&mut self, words: impl Into<String>, undone: Option<Undone>, cx: &mut Context<Self>) {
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
        let Some(Toasted { undone: Some(undone), .. }) = self.toasted.take() else { return };
        match undone {
            Undone::Notes(ids) => {
                // (The last one first: each goes back where it was.)
                for id in ids.into_iter().rev() {
                    self.put_note_back(id, cx);
                }
                self.wants_focus = Some(self.focus.clone());
                self.rebuild(cx);
            }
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
            Undone::Job { text, base } => self.job_again(text, base, cx),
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
