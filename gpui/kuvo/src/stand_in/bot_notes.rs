//! The stand-in's bots' notes, in a box's own words: worked out by what the box itself uses
//! (`kuvo_protocol::bot_memory`), read and saved apart from a bot's page as `bots.memory` does, or
//! on the page as a computer from before it says them.

use std::collections::{BTreeMap, HashMap};

use kuvo_protocol::bot_memory::{Edit, INDEX, Named, Notes, Now, Outcome, Removal, Texts, with, without};
use serde_json::{Value, json};

use super::{HOME, HOUR, StandIn, bots::Bots, now_ms};

/// Every bot's notes, by their files (none: it's there and can't be read).
#[derive(Default)]
pub struct BotNotes {
    bots: HashMap<String, BTreeMap<String, Option<Now>>>,
    // COMPAT(2027-06-22): goes with the app's own reading of an older computer's page.
    /// A box from before `bots.memory`.
    older: bool,
    /// They can't be read now, though the rest of the bot can.
    unreadable: bool,
    /// Part of them can't be looked at.
    partly: Option<String>,
    /// Their list comes, and their words are still on their way.
    wordless: bool,
    /// The connection closes as one is changed.
    pub(super) cut: Cut,
    /// The removed ones, by their removals' IDs.
    trash: HashMap<String, Trashed>,
    /// A box from before `bots.memory.remove`.
    pub(super) keeps_all: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Cut {
    #[default]
    No,
    /// Before the change got there.
    Before,
    /// After: it's made, and nobody hears so.
    After,
}

struct Trashed {
    bot: String,
    file: String,
    note: Now,
    named: Vec<Named>,
}

fn revision(text: &str) -> String {
    format!("revision-{text}")
}

impl BotNotes {
    fn of(&mut self, bot: &str, now: f64) -> &mut BTreeMap<String, Option<Now>> {
        self.bots.entry(bot.to_owned()).or_insert_with(|| {
            let note = |text: &str, ago: f64| Some(Now { text: text.into(), changed: Some(now - ago * HOUR) });
            BTreeMap::from([(INDEX.into(), note("# Notes", 2.)), ("memory/releases.md".into(), note("Ship on Friday.", 72.))])
        })
    }

    /// The page's own memory section, as an older box says it: one note's words at a time.
    pub(super) fn on_page(&mut self, bot: &str, apart: bool, picked: Option<String>, now: f64) -> Option<Value> {
        if apart && !self.older {
            return None;
        }
        let files = self.of(bot, now);
        let selected = picked.filter(|file| files.contains_key(file)).or_else(|| files.keys().next().cloned());
        let rows: Vec<_> = files.iter().map(|(file, note)| {
            let open = Some(file) == selected.as_ref();
            let text = note.as_ref().filter(|_| open).map(|note| note.text.as_str());
            let mut row = json!({"id":file,"title":file,"kind":"file","detail":text.unwrap_or_default(),
                "meta":text.map(revision).unwrap_or_default(),"action":if open {"edit"} else {"select"}});
            if file == INDEX {
                row["label"] = json!("Main notes");
            }
            row
        }).collect();
        let mut memory = json!({"id":"memory","title":"Memory","rows":rows});
        if files.is_empty() {
            memory["empty"] = json!("Nothing saved in memory yet.");
        }
        Some(memory)
    }

    /// `texts`: the notes whose words are asked for along with the list.
    pub(super) fn read(&mut self, bot: &str, name: &str, known: Option<&str>, texts: Texts, now: f64) -> (u16, Value) {
        if self.older {
            return (404, json!({ "message": "Not found" }));
        }
        if self.unreadable {
            return (503, json!({ "message": "Couldn’t open the bot’s folder." }));
        }
        let failed = self.partly.clone();
        let files: Vec<_> = self.of(bot, now).iter().map(|(file, note)| (file.clone(), note.clone())).collect();
        let texts = if self.wordless { Texts::Of(Vec::new()) } else { texts };
        let mut answer = Notes { bot: name, read_each_time: 24_000, revision }.list(&files, failed.as_deref(), known, &texts);
        if answer.get("notes").is_some() {
            answer["folder"] = json!(format!("{HOME}/.kuvo-code/bots/{bot}"));
        }
        (200, answer)
    }

    pub(super) fn save(&mut self, bot: &str, name: &str, body: &Value, now: f64) -> (u16, Value) {
        let Ok(edit) = serde_json::from_value::<Edit>(body.clone()) else {
            return (400, json!({ "message": "Choose a note to save." }));
        };
        if self.older {
            return (404, json!({ "message": "Not found" }));
        }
        let notes = Notes { bot: name, read_each_time: 24_000, revision };
        let files = self.of(bot, now);
        let index = files.get(INDEX).cloned().flatten().map(|note| note.text);
        let (text, merged) = match notes.change(&edit, files.get(&edit.file).and_then(Option::as_ref), index.as_deref()) {
            Outcome::Write { text, merged } => (text, merged),
            Outcome::Create(text) => (text, false),
            Outcome::Ask(asked) => return (409, asked),
        };
        let note = Now { text, changed: Some(now) };
        files.insert(edit.file.clone(), Some(note.clone()));
        (200, notes.saved(&edit.file, &note, index.as_deref(), merged))
    }

    fn remove(&mut self, bot: &str, name: &str, body: &Value, now: f64) -> (u16, Value) {
        let Ok(asked) = serde_json::from_value::<Removal>(body.clone()) else {
            return (400, json!({ "message": "Choose a memory file from the list." }));
        };
        if self.trash.contains_key(&asked.id) {
            return (200, json!({}));
        }
        let files = self.of(bot, now);
        let index = files.get(INDEX).cloned().flatten();
        let Some(note) = files.get(&asked.file).cloned().flatten() else {
            return (200, json!({ "gone": true }));
        };
        if revision(&note.text) != asked.revision {
            let mut changed = Notes { bot: name, read_each_time: 24_000, revision }.saved(&asked.file, &note, index.as_ref().map(|index| index.text.as_str()), false);
            changed["message"] = json!(format!("{name} just changed this note, so it’s still here."));
            return (409, changed);
        }
        files.remove(&asked.file);
        let mut named = Vec::new();
        if let Some(index) = index {
            let (text, taken) = without(&index.text, &asked.file);
            if !taken.is_empty() {
                files.insert(INDEX.into(), Some(Now { text, changed: Some(now) }));
                named = taken;
            }
        }
        self.trash.insert(asked.id, Trashed { bot: bot.to_owned(), file: asked.file, note, named });
        (200, json!({}))
    }

    fn restore(&mut self, bot: &str, name: &str, body: &Value, now: f64) -> (u16, Value) {
        let id = body["id"].as_str().unwrap_or_default();
        let Some(Trashed { file, note, named, .. }) = self.trash.remove(id).filter(|trashed| trashed.bot == bot) else {
            return (404, json!({ "message": "This note isn’t in the trash any more." }));
        };
        let files = self.of(bot, now);
        if files.contains_key(&file) {
            self.trash.insert(id.to_owned(), Trashed { bot: bot.to_owned(), file, note, named });
            return (409, json!({ "message": "The bot wrote this note again meanwhile, so the one you removed stays in the trash." }));
        }
        files.insert(file.clone(), Some(note.clone()));
        if !named.is_empty() {
            let index = files.get(INDEX).cloned().flatten().map(|index| index.text).unwrap_or_default();
            let text = named.iter().rev().fold(index, |text, named| with(&text, named).unwrap_or(text));
            files.insert(INDEX.into(), Some(Now { text, changed: Some(now) }));
        }
        let index = files.get(INDEX).cloned().flatten().map(|index| index.text);
        (200, Notes { bot: name, read_each_time: 24_000, revision }.saved(&file, &note, index.as_deref(), false))
    }

    /// The same through the bot's own route, as an older app or for an older box.
    pub(super) fn save_on_page(&mut self, bot: &str, edit: &Value, now: f64) -> Result<(), (u16, Value)> {
        let Some(Some(note)) = self.of(bot, now).get_mut(edit["file"].as_str().unwrap_or_default()) else {
            return Err((400, json!({ "message": "Choose a memory file." })));
        };
        if edit["revision"] != revision(&note.text) {
            return Err((409, json!({ "message": "This file changed." })));
        }
        *note = Now { text: edit["text"].as_str().unwrap_or_default().to_owned(), changed: Some(now) };
        Ok(())
    }
}

impl Bots {
    pub(super) fn notes_answer(&mut self, method: &str, bot: &str, query: &dyn Fn(&str) -> Option<String>, body: &Value, now: f64) -> (u16, Value) {
        if self.down {
            return (503, json!({ "message": "Offline" }));
        }
        let Some(name) = self.bots.iter().find(|row| row["id"] == json!(bot)).and_then(|row| row["name"].as_str()).map(str::to_owned) else {
            return (404, json!({ "message": "There’s no such bot here." }));
        };
        if method == "PUT" {
            return self.notes.save(bot, &name, body, now);
        }
        if method == "DELETE" {
            return self.notes.remove(bot, &name, body, now);
        }
        if method == "POST" {
            return self.notes.restore(bot, &name, body, now);
        }
        // (More than one `text`: a line each.)
        let texts = if query("texts").is_some() { Texts::All } else { Texts::Of(query("text").iter().flat_map(|files| files.lines()).map(str::to_owned).collect()) };
        self.notes.read(bot, &name, query("known").as_deref(), texts, now)
    }
}

impl StandIn {
    fn change_notes<T>(&self, change: impl FnOnce(&mut BotNotes, f64) -> T) -> T {
        let mut state = self.state();
        let now = state.made.unwrap_or_else(now_ms);
        change(&mut state.bots.notes, now)
    }

    /// What `bot`'s MEMORY.md holds, its only note; none: it has none yet.
    pub fn set_bot_memory(&self, bot: &str, text: Option<&str>) {
        self.change_notes(|notes, _| notes.bots.insert(bot.to_owned(), BTreeMap::new()));
        if let Some(text) = text {
            self.write_bot_note(bot, INDEX, text, 2.);
        }
    }

    /// The 31 notes of a bot that looks after a small shop's website.
    pub fn shop_notes(&self, bot: &str) {
        #[derive(serde::Deserialize)]
        struct Written {
            file: String,
            ago: f64,
            text: String,
        }
        let notes: Vec<Written> = serde_json::from_str(include_str!("shop-notes.json")).expect("the shop's notes");
        self.set_bot_memory(bot, None);
        for note in notes {
            self.write_bot_note(bot, &note.file, &note.text, note.ago);
        }
    }

    /// That bot's job, a long one.
    pub fn shop_job(&self, bot: &str) {
        let made = self.state().made.unwrap_or_else(now_ms);
        self.set_bot_job(bot, include_str!("shop-job.md").trim(), made - 8. * 24. * HOUR);
    }

    /// A note the bot wrote `ago` hours ago.
    pub fn write_bot_note(&self, bot: &str, file: &str, text: &str, ago: f64) {
        self.change_notes(|notes, now| notes.of(bot, now).insert(file.to_owned(), Some(Now { text: text.to_owned(), changed: Some(now - ago * HOUR) })));
    }

    /// The bot removed one of its notes.
    pub fn remove_bot_note(&self, bot: &str, file: &str) {
        self.change_notes(|notes, now| notes.of(bot, now).remove(file));
    }

    /// A note that's there and can't be read.
    pub fn break_bot_note(&self, bot: &str, file: &str) {
        self.change_notes(|notes, now| notes.of(bot, now).insert(file.to_owned(), None));
    }

    /// A note's whole file, as it's there now.
    pub fn bot_note(&self, bot: &str, file: &str) -> Option<String> {
        self.change_notes(|notes, now| notes.of(bot, now).get(file).cloned().flatten()).map(|note| note.text)
    }

    /// Whether its bots' notes can be read; the rest of each bot still is.
    pub fn bot_notes_readable(&self, readable: bool) {
        self.change_notes(|notes, _| notes.unreadable = !readable);
    }

    /// Part of them can't be looked at, in a box's words.
    pub fn bot_notes_partly(&self, words: Option<&str>) {
        self.change_notes(|notes, _| notes.partly = words.map(str::to_owned));
    }

    /// A save doesn't get there: its computer goes away on the way.
    pub fn bot_notes_cut(&self, cut: bool) {
        self.change_notes(|notes, _| notes.cut = if cut { Cut::Before } else { Cut::No });
    }

    /// A change gets there, and the connection closes before anyone hears so.
    pub fn bot_notes_cut_after(&self) {
        self.change_notes(|notes, _| notes.cut = Cut::After);
    }

    /// A box from before a note could be removed.
    pub fn bot_notes_stay(&self) {
        self.change_notes(|notes, _| notes.keeps_all = true);
    }

    /// Their list comes, and their words don't.
    pub fn bot_notes_wordless(&self) {
        self.change_notes(|notes, _| notes.wordless = true);
    }

    /// A box from before a bot's notes were read apart from its page.
    pub fn bot_notes_on_page(&self) {
        self.change_notes(|notes, _| notes.older = true);
    }
}
