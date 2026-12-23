//! A bot's notes, read and saved apart from its page (`bots.memory`): its list first, then the
//! notes' texts, only those that changed since. A computer from before it still says them on the
//! bot's page, one text at a time: the same [`Notes`], with less known of each.
use serde::{Deserialize, Serialize};

use crate::{
    BoxClient, Error, Result,
    bots::{BotChange, MemoryEdit, Outcome, PageSection},
    error::Refusal,
    paths,
    transport::Request,
};

/// What a bot reads every time.
const INDEX: &str = "MEMORY.md";

/// A note's row.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Note {
    /// `MEMORY.md`, or `memory/<name>.md`.
    pub file: String,
    pub title: String,
    /// About two lines of what it says, where it has no summary of its own.
    #[serde(default)]
    pub gist: String,
    /// The summary written into it, where it has one of its own.
    pub summary: Option<String>,
    /// When it last changed (ms).
    pub changed: Option<f64>,
    /// Its file's, with which a change is saved.
    #[serde(default)]
    pub revision: String,
    /// Read every time, not looked up when needed.
    #[serde(default)]
    pub always: bool,
    /// Something to know about it, in its box's words.
    pub line: Option<String>,
    /// It's there and couldn't be read: why.
    pub failed: Option<String>,
}

impl Note {
    /// What its row says of it.
    pub fn says(&self) -> &str {
        self.summary.as_deref().filter(|summary| !summary.is_empty()).unwrap_or(&self.gist)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct NoteText {
    pub file: String,
    pub text: String,
    /// Of the file it was read from.
    pub revision: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Notes {
    /// Of the whole list; asked with next time, so an unchanged one isn't sent again.
    #[serde(default)]
    pub revision: String,
    /// None: as they were.
    pub notes: Option<Vec<Note>>,
    #[serde(default)]
    pub texts: Vec<NoteText>,
    /// Part of them couldn't be looked at.
    pub failed: Option<String>,
    /// The bot's own folder, on its computer.
    pub folder: Option<String>,
}

/// Which texts to read along with the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Texts<'a> {
    None,
    All,
    Of(&'a [String]),
}

/// A note's words, and its own summary where it has one.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct NoteWords {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NoteSave {
    pub file: String,
    /// The note's as the change was begun; empty writes one that isn't there any more again.
    pub revision: String,
    #[serde(flatten)]
    pub words: NoteWords,
    /// What it said then: a change made elsewhere in it meanwhile is kept too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<NoteWords>,
}

/// What came of a save.
#[derive(Clone, Debug, PartialEq)]
pub enum NoteSaved {
    /// As it is now, with the bot's own change in it where it made one meanwhile.
    Done { note: Note, text: String },
    /// The bot changed the same lines: both, to pick from.
    Changed(Box<NoteChanged>),
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct NoteChanged {
    pub message: String,
    /// As it is now (none: the bot removed it).
    pub note: Option<Note>,
    #[serde(default)]
    pub text: String,
    /// The lines that differ, the bot's and yours.
    #[serde(default)]
    pub theirs: String,
    #[serde(default)]
    pub yours: String,
    #[serde(default)]
    pub gone: bool,
}

/// What came of removing one.
#[derive(Clone, Debug, PartialEq)]
pub enum NoteRemoved {
    /// It's in its computer's trash.
    Done,
    /// It wasn't there any more.
    Gone,
    /// The bot changed it meanwhile, so it's still there.
    Changed(Box<NoteChanged>),
}

/// A computer whose bots' notes can be removed, and put back, says this.
const REMOVE: &str = "bots.memory.remove";

impl BoxClient {
    /// A bot's notes. `known`: the list's revision last read.
    pub fn bot_notes(&self, bot: &str, known: Option<&str>, texts: Texts) -> Result<Notes> {
        let mut query = Vec::new();
        if let Some(known) = known {
            query.push(format!("known={}", paths::query_value(known)));
        }
        match texts {
            Texts::None => {}
            Texts::All => query.push("texts=all".to_owned()),
            Texts::Of(files) => query.extend(files.iter().map(|file| format!("text={}", paths::query_value(file)))),
        }
        let query = if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) };
        self.get(&format!("kuvo/bots/{}/memory{query}", paths::segment(bot)))
    }

    /// Saves a change to a note, on the computer the bot is on.
    pub fn save_note(&self, bot: &str, save: &NoteSave) -> Result<NoteSaved> {
        #[derive(Deserialize)]
        struct Saved {
            note: Note,
            text: String,
        }
        let body = serde_json::to_value(save).map_err(|error| Error::BadAnswer(error.to_string()))?;
        let response = self.send(&Request {
            method: "PUT".into(),
            path: format!("kuvo/bots/{}/memory", paths::segment(bot)),
            headers: Vec::new(),
            body: Some(body),
        })?;
        let unread = |error: serde_json::Error| Error::BadAnswer(error.to_string());
        if response.is_success() {
            let saved: Saved = serde_json::from_slice(&response.body).map_err(unread)?;
            return Ok(NoteSaved::Done { note: saved.note, text: saved.text });
        }
        // (A refusal with nothing to pick between, like a bot being moved, is only its words.)
        if response.status == 409
            && let Ok(changed) = serde_json::from_slice::<NoteChanged>(&response.body)
            && (changed.gone || changed.note.is_some())
        {
            return Ok(NoteSaved::Changed(Box::new(changed)));
        }
        Err(Error::Refused(Refusal::from_answer(response.status, &response.body)))
    }

    /// Puts a note in its computer's trash. `id` is this removal's own: asked again with it,
    /// nothing more happens, and [`Self::restore_note`] puts the note back by it.
    pub fn remove_note(&self, bot: &str, file: &str, revision: &str, id: &str) -> Result<NoteRemoved> {
        let response = self.send(&Request {
            method: "DELETE".into(),
            path: format!("kuvo/bots/{}/memory", paths::segment(bot)),
            headers: Vec::new(),
            body: Some(serde_json::json!({ "file": file, "revision": revision, "id": id })),
        })?;
        if response.is_success() {
            #[derive(Deserialize)]
            struct Removed {
                #[serde(default)]
                gone: bool,
            }
            let removed: Removed = serde_json::from_slice(&response.body).map_err(|error| Error::BadAnswer(error.to_string()))?;
            return Ok(if removed.gone { NoteRemoved::Gone } else { NoteRemoved::Done });
        }
        if response.status == 409
            && let Ok(changed) = serde_json::from_slice::<NoteChanged>(&response.body)
            && changed.note.is_some()
        {
            return Ok(NoteRemoved::Changed(Box::new(changed)));
        }
        let refusal = Refusal::from_answer(response.status, &response.body);
        Err(if refusal.older_box { Error::NeedsUpdating { missing: vec![REMOVE.to_owned()] } } else { Error::Refused(refusal) })
    }

    /// Puts a removed note back, with what its main notes said of it.
    pub fn restore_note(&self, bot: &str, id: &str) -> Result<(Note, String)> {
        #[derive(Deserialize)]
        struct Back {
            note: Note,
            text: String,
        }
        let back: Back = self.value(&Request::post(format!("kuvo/bots/{}/memory/restore", paths::segment(bot)), serde_json::json!({ "id": id })))?;
        Ok((back.note, back.text))
    }

    // COMPAT(2027-06-22): a computer from before `bots.memory`. Goes, with `Notes::of_page` and
    // `MemoryEdit`, once every supported one has it.
    /// Saves a change as such a computer takes it: it knows no summary, and keeps nothing changed
    /// meanwhile.
    pub fn save_note_on_page(&self, bot: &str, save: &NoteSave) -> Result<()> {
        let memory = MemoryEdit { file: save.file.clone(), revision: save.revision.clone(), text: save.words.text.clone() };
        match self.change_bot(bot, &BotChange { memory: Some(memory), ..BotChange::default() })? {
            Outcome::Done(_) => Ok(()),
            Outcome::Held(_) => Err(Error::BadAnswer("The computer hasn’t confirmed the save.".into())),
        }
    }
}

impl Notes {
    /// The notes as such a computer says them on the bot's page, with one text.
    pub fn of_page(section: &PageSection) -> Self {
        let mut texts = Vec::new();
        let notes = section.rows.iter().map(|row| {
            if matches!(row.action.as_deref(), Some("edit" | "open")) {
                texts.push(NoteText { file: row.title.clone(), text: row.detail.clone(), revision: row.meta.clone() });
            }
            let name = row.title.trim_start_matches("memory/");
            Note {
                file: row.title.clone(),
                title: row.label.clone().unwrap_or_else(|| name.to_owned()),
                revision: row.meta.clone(),
                always: row.title == INDEX,
                ..Note::default()
            }
        });
        Self { notes: Some(notes.collect()), failed: section.failed.clone().or_else(|| section.note.clone()), revision: String::new(), folder: None, texts }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_sends_only_what_it_has() {
        let words = |text: &str, summary: Option<&str>| NoteWords { text: text.into(), summary: summary.map(str::to_owned) };
        let save = NoteSave { file: "memory/a.md".into(), revision: "r1".into(), words: words("Hi", None), base: None };
        assert_eq!(serde_json::to_value(&save).unwrap(), serde_json::json!({"file":"memory/a.md","revision":"r1","text":"Hi"}));
        let save = NoteSave { words: words("Hi", Some("In short")), base: Some(words("Ho", None)), ..save };
        assert_eq!(
            serde_json::to_value(&save).unwrap(),
            serde_json::json!({"file":"memory/a.md","revision":"r1","text":"Hi","summary":"In short","base":{"text":"Ho"}})
        );
    }

    #[test]
    fn an_older_computers_page_says_the_same_notes() {
        let section: PageSection = serde_json::from_value(serde_json::json!({"id":"memory","title":"Memory","rows":[
            {"id":"memory","kind":"file","title":"MEMORY.md","label":"Main notes","detail":"","meta":"","action":"select"},
            {"id":"memory/ship.md","kind":"file","title":"memory/ship.md","detail":"On Friday.","meta":"r1","action":"edit"}]}))
        .unwrap();
        let notes = Notes::of_page(&section);
        let rows = notes.notes.unwrap();
        assert_eq!(rows.iter().map(|note| (note.title.as_str(), note.always)).collect::<Vec<_>>(), vec![("Main notes", true), ("ship.md", false)]);
        assert_eq!(notes.texts, vec![NoteText { file: "memory/ship.md".into(), text: "On Friday.".into(), revision: "r1".into() }]);
    }
}
