//! One search for all of Settings (#5285): your own topics, which are this app's and searched
//! here, and every one of your computers' settings, each searched by that computer's own box
//! (`kuvo/settings?q=`, PROTOCOL.md "A box's settings"), asked of every computer listed. What's
//! found is one page of results grouped by where each lives ("General", "devbox › Agents"); a
//! computer that couldn't be asked, or didn't answer in time, says so there. Picking one opens its
//! page at its row.

use std::time::Duration;

use gpui::{Context, Task};
use kuvo_box::BoxClient;
use kuvo_box::settings_pages::{Found, Searched};

use super::rows::{Act, Block, Control, Row};
use super::{Item, SettingsView, Side, box_key, described, layout, rows, yours_key};
use crate::areas::Reading;

/// How long typing pauses before the search is asked.
const PAUSE: Duration = Duration::from_millis(180);
/// How long a computer has to answer before the results say it didn't.
pub const WAIT: Duration = Duration::from_secs(10);

/// One of your computers, as a search asked it.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    /// Its key in `kuvo/computers` (empty: the window's).
    key: String,
    name: String,
    answer: Answer,
}

#[derive(Clone, Debug)]
enum Answer {
    /// Asked, with what it answered the search before (shown until it answers this one).
    Asking(Option<Searched>),
    Answered(Searched),
    /// It couldn't be asked, or didn't answer.
    None,
}

impl Asked {
    fn searched(&self) -> Option<&Searched> {
        match &self.answer {
            Answer::Answered(searched) | Answer::Asking(Some(searched)) => Some(searched),
            _ => None,
        }
    }
}

/// The searches under way, apart from the page's own reading (a page read again never stops one).
#[derive(Default)]
pub(super) struct Searches {
    pub asked: Vec<Asked>,
    tasks: Vec<Task<()>>,
}

/// Whether every word is in `text` (each lowercase).
fn has_all(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    words.iter().all(|word| text.contains(word))
}

impl SettingsView {
    /// The search typed: asked of every computer once typing pauses (at once where nothing is
    /// live), and the page shows what's found as each answers.
    pub(super) fn searched(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.query = query;
        self.searches.tasks.clear();
        if self.query.is_empty() {
            self.searches.asked.clear();
        } else if self.live {
            self.searches.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PAUSE).await;
                this.update(cx, |this, cx| this.ask_everywhere(cx)).ok();
            }));
        } else {
            self.ask_everywhere(cx);
        }
        self.rebuild(cx);
    }

    /// Asks each of your computers' boxes what the search finds there: the window's, and each
    /// other one this app reaches. One away, on an older Kuvo, or not reached from here is asked
    /// nothing, and said not to have answered.
    fn ask_everywhere(&mut self, cx: &mut Context<Self>) {
        let query = self.query.clone();
        let computers = match &self.computers {
            Reading::Ready(computers) if computers.iter().any(|computer| computer.here) => computers.clone(),
            // (Before your computers are read, the window's alone.)
            _ => Vec::new(),
        };
        let listed: Vec<(String, String, Option<BoxClient>)> = if computers.is_empty() {
            vec![(String::new(), self.this_box.clone(), Some(self.home.clone()))]
        } else {
            computers
                .iter()
                .map(|computer| {
                    if computer.here {
                        return (String::new(), self.this_box.clone(), Some(self.home.clone()));
                    }
                    let reached = !computer.is_older() && !matches!(computer.reach.as_str(), "away" | "connecting" | "unknown");
                    (computer.key.clone(), computer.name.clone(), reached.then(|| self.home.computer(computer)).flatten())
                })
                .collect()
        };
        self.searches.tasks.clear();
        self.searches.asked = listed
            .iter()
            .map(|(key, name, client)| {
                let before = self.searches.asked.iter().find(|each| each.key == *key).and_then(Asked::searched).cloned();
                Asked { key: key.clone(), name: name.clone(), answer: if client.is_some() { Answer::Asking(before) } else { Answer::None } }
            })
            .collect();
        for (key, _, client) in listed {
            let Some(client) = client else { continue };
            if !self.live {
                let answer = client.settings_search(&query);
                self.answered(&key, &query, answer);
                continue;
            }
            let asking = query.clone();
            self.searches.tasks.push(cx.spawn(async move |this, cx| {
                let words = asking.clone();
                let answer = cx.background_executor().spawn(async move { client.settings_search(&words) }).await;
                this.update(cx, |this, cx| {
                    this.answered(&key, &asking, answer);
                    this.rebuild(cx);
                })
                .ok();
            }));
        }
        if self.live {
            // (One that hasn't answered in time is said not to have; what it says later still shows.)
            self.searches.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WAIT).await;
                this.update(cx, |this, cx| {
                    this.searches.asked.iter_mut().filter(|each| matches!(each.answer, Answer::Asking(_))).for_each(|each| each.answer = Answer::None);
                    this.rebuild(cx);
                })
                .ok();
            }));
        }
    }

    fn answered(&mut self, key: &str, query: &str, answer: kuvo_box::Result<Searched>) {
        if query != self.query {
            return;
        }
        if let Some(each) = self.searches.asked.iter_mut().find(|each| each.key == key) {
            each.answer = answer.map_or(Answer::None, Answer::Answered);
        }
    }

    /// The page of results: what's found, grouped by where it lives, your own topics first, then
    /// each computer's tabs; each computer that didn't answer, after them.
    pub(super) fn found_items(&self) -> Vec<Item> {
        let words: Vec<&str> = self.query.split_whitespace().collect();
        let mut groups: Vec<(String, Vec<Row>)> = Vec::new();
        let home = self.searches.asked.iter().find(|each| each.key.is_empty()).and_then(Asked::searched);
        // Your own topics, with what's the same on all your computers (the window's computer's).
        for entry in self.entries(Side::Yours) {
            let place = yours_key(&entry.id);
            let mut found = Vec::new();
            if has_all(&format!("{} {}", entry.title, entry.words), &words) {
                found.push(result(format!("found-topic-{}", entry.id), &entry.title, "", &place, None));
            }
            for block in self.blocks(&entry) {
                match block {
                    Block::Group(_, _, rows) => found.extend(rows.into_iter().filter(|row| !row.title.is_empty() && words.iter().all(|word| row.matches(word))).map(|row| result(format!("found-{}", row.key), &row.title, &row.detail, &place, Some(row.key.clone())))),
                    Block::Keys(keys) => found.extend(keys.into_iter().filter(|shortcut| words.iter().all(|word| shortcut.matches(word))).map(|shortcut| result(format!("found-{}", shortcut.key), &shortcut.title, &shortcut.place, &place, Some(shortcut.key.clone())))),
                    Block::Note { .. } => {}
                }
            }
            let shared = home.and_then(|searched| searched.found.as_ref()).into_iter().flatten().filter(|each| layout::shared_on(&entry.id).any(|section| section == each.section));
            found.extend(shared.map(|each| found_row("", &place, each)));
            if !found.is_empty() {
                groups.push((entry.title.clone(), found));
            }
        }
        // Each computer's, by its tabs.
        for asked in &self.searches.asked {
            let Some(searched) = asked.searched() else { continue };
            let by_words = |title: &str, line: &str, keywords: &str| has_all(&format!("{title} {line} {keywords}"), &words);
            let found: Vec<Found> = match &searched.found {
                Some(found) => found.clone(),
                // (An older box doesn't search: its sections, by their own words.)
                None => searched.sections.iter().filter(|section| by_words(&section.title, &section.line, &section.keywords.join(" "))).map(|section| Found { section: section.id.clone(), row: None, title: section.title.clone(), line: Some(section.line.clone()), group: None }).collect(),
            };
            // What this app still draws itself for a computer, by its name and words.
            let own = rows::OWN.iter().filter(|listed| !searched.sections.iter().any(|section| section.id == listed.id) && by_words(listed.title, "", listed.keywords)).map(|listed| Found { section: listed.id.into(), row: None, title: listed.title.into(), line: None, group: None });
            let found: Vec<Found> = found.into_iter().chain(own).filter(|each| !layout::off_tabs(&each.section)).collect();
            for tab in layout::TABS {
                let tab_of = |each: &Found| layout::tab_of(&each.section, searched.sections.iter().find(|section| section.id == each.section).and_then(|section| section.tab.as_deref())).id;
                let place = box_key(&asked.key, tab.id);
                let rows: Vec<Row> = found.iter().filter(|each| tab_of(each) == tab.id).map(|each| found_row(&asked.key, &place, each)).collect();
                if !rows.is_empty() {
                    groups.push((format!("{} › {}", asked.name, tab.title), rows));
                }
            }
        }
        let mut items = vec![Item::Title("Search".into())];
        let asking = self.searches.asked.iter().any(|each| matches!(each.answer, Answer::Asking(None)));
        if groups.is_empty() && !asking {
            items.push(Item::Nothing(self.query.clone()));
        }
        for (label, rows) in groups {
            items.push(Item::Group { label, words: String::new() });
            let count = rows.len();
            items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row { row: Box::new(row), first: ix == 0, last: ix + 1 == count }));
        }
        if asking {
            items.push(Item::Note { key: "search-asking".into(), words: "Searching…".into(), busy: true, warning: false });
        }
        for asked in self.searches.asked.iter().filter(|each| matches!(each.answer, Answer::None)) {
            let key = if asked.key.is_empty() { "here" } else { asked.key.as_str() };
            items.push(Item::Note { key: format!("search-no-answer-{key}"), words: format!("{} didn’t answer.", asked.name), busy: false, warning: true });
        }
        items
    }

    /// The results' headings, in order, as drawn (where they live: "General", "devbox › Agents").
    pub fn found_groups(&self) -> Vec<String> {
        if !self.is_searching() {
            return Vec::new();
        }
        self.items.iter().filter_map(|item| match item {
            Item::Group { label, .. } => Some(label.clone()),
            _ => None,
        }).collect()
    }

    /// A result picked: the search goes, and its page opens at its row once it's drawn.
    pub(super) fn open_found(&mut self, place: String, row: Option<String>, cx: &mut Context<Self>) {
        self.reveal = row.map(|row| (place.clone(), row));
        self.leave_search(cx);
        cx.emit(super::Pick { place, record: true });
    }

    /// The search is left (a place picked): its field emptied, and the page drawn again.
    pub(super) fn leave_search(&mut self, cx: &mut Context<Self>) {
        if self.is_searching() {
            self.search.update(cx, |field, cx| field.set_text("", cx));
            self.searched(String::new(), cx);
        }
    }

    /// The page open has the row a result was picked for: it's scrolled to (its card's heading
    /// over it, where it's the card's first).
    pub(super) fn reveal_found(&mut self) {
        let Some((place, key)) = &self.reveal else { return };
        if *place != self.place() {
            return;
        }
        let at = self.items.iter().position(|item| match item {
            Item::Row { row, .. } => row.key == *key,
            Item::Keys(shortcut) => shortcut.key == *key,
            _ => false,
        });
        if let Some(mut ix) = at {
            if ix > 0 && matches!(self.items[ix - 1], Item::Group { .. }) {
                ix -= 1;
            }
            self.reveal = None;
            self.scroll_back = None;
            self.list.scroll_to(gpui::ListOffset { item_ix: ix, offset_in_item: gpui::px(0.) });
        }
    }
}

/// A result's row: its words, and the place it opens (`row`: the row it's at, by key).
fn result(key: String, title: &str, detail: &str, place: &str, row: Option<String>) -> Row {
    Row::new(key, title, detail, Control::Opens(Act::Found { place: place.to_owned(), row }))
}

/// What a computer's box found, as a result opening `place`.
fn found_row(computer: &str, place: &str, found: &Found) -> Row {
    let computer = if computer.is_empty() { "here" } else { computer };
    let id = found.row.as_deref().unwrap_or(&found.section);
    result(format!("found-{computer}-{}-{id}", found.section), &found.title, found.line.as_deref().unwrap_or_default(), place, found.row.as_deref().map(described::key))
}
