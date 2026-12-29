//! One search for all of Settings (#5285): your own topics, which are this app's and searched
//! here, and every one of your computers' settings, each searched by that computer's own box
//! (`kuvo/settings?q=`, PROTOCOL.md "A box's settings"), asked of every computer listed. What's
//! found is one page of results grouped by where each lives ("General", "devbox › Agents"); a
//! computer that couldn't be asked says why, quietly, and one that didn't answer in time says so.
//! Picking one opens its page at its row.

use std::time::Duration;

use gpui::{Context, Task};
use kuvo_box::BoxClient;
use kuvo_box::areas::Computer;
use kuvo_box::settings_pages::{Found, Searched};

use super::rows::{Act, Block, Control, Row};
use super::{Item, SettingsView, Side, box_key, described, layout, yours_key};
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
    Asking,
    Answered(Searched),
    /// It couldn't be asked (away, on an older Kuvo, or not reached from here), and why: asked once
    /// it is.
    Unreached(String),
    /// It was asked, and didn't answer (it refused, or not in time).
    None,
}

impl Answer {
    fn of(client: &Result<BoxClient, String>) -> Answer {
        client.as_ref().map_or_else(|why| Answer::Unreached(why.clone()), |_| Answer::Asking)
    }
}

/// Why `computer` can't be asked now, as the rest of the app says it. None of it is a fault: one
/// that's offline is asked once it's back, and a sandbox on standby isn't woken for a search.
fn unreached(computer: &Computer) -> String {
    let name = &computer.name;
    if computer.is_older() {
        return crate::workspace::held_words(Some(name), false).1;
    }
    let missing = |why: &str| format!("{why}. Its settings aren’t in here.");
    let standby = computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.standby.is_some());
    match (computer.reach.as_str(), &computer.settings_notice) {
        ("away", _) if standby => missing(&format!("{name} is on standby")),
        ("away", Some(notice)) => missing(&notice.title),
        ("away", None) => missing(&format!("{name} is offline")),
        ("connecting", Some(notice)) => notice.title.clone(),
        ("connecting", None) => format!("Connecting to {name}…"),
        _ => missing(&format!("This app can’t reach {name} yet")),
    }
}

impl Asked {
    fn searched(&self) -> Option<&Searched> {
        match &self.answer {
            Answer::Answered(searched) => Some(searched),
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
    /// live), and the page shows what's found as each answers. Meanwhile it says it's searching:
    /// what was found for what was typed before isn't shown for this.
    pub(super) fn searched(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.query = query;
        self.searches.tasks.clear();
        self.searches.asked.clear();
        if self.query.is_empty() {
            // (Nothing to ask.)
        } else if self.live {
            self.searches.asked = self.to_ask().into_iter().map(|(key, name, client)| Asked { key, name, answer: Answer::of(&client) }).collect();
            self.searches.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PAUSE).await;
                this.update(cx, |this, cx| this.ask_everywhere(cx)).ok();
            }));
        } else {
            self.ask_everywhere(cx);
        }
        self.rebuild(cx);
    }

    /// Your computers a search asks, each with its box where this app reaches it now: the
    /// window's, and each other one. One away, on an older Kuvo, or not reached from here says why
    /// instead. A sandbox still being made, or whose plan ended, has no settings to look through.
    fn to_ask(&self) -> Vec<(String, String, Result<BoxClient, String>)> {
        let computers = match &self.computers {
            Reading::Ready(computers) if computers.iter().any(|computer| computer.here) => computers.clone(),
            // (Before your computers are read, the window's alone.)
            _ => return vec![(String::new(), self.this_box.clone(), Ok(self.home.clone()))],
        };
        computers
            .iter()
            .filter(|computer| computer.here || computer.sandbox.as_ref().is_none_or(|sandbox| sandbox.computer_key.is_some() && !sandbox.only_its_plan()))
            .map(|computer| {
                if computer.here {
                    return (String::new(), self.this_box.clone(), Ok(self.home.clone()));
                }
                let reached = !computer.is_older() && !matches!(computer.reach.as_str(), "away" | "connecting" | "unknown");
                (computer.key.clone(), computer.name.clone(), reached.then(|| self.home.computer(computer)).flatten().ok_or_else(|| unreached(computer)))
            })
            .collect()
    }

    /// Your computers changed while searching: one that couldn't be asked and now can be is asked
    /// (one added, too); what the others answered stays as it is.
    pub(super) fn computers_changed(&mut self, cx: &mut Context<Self>) {
        if !self.is_searching() || self.searches.asked.is_empty() {
            return;
        }
        let query = self.query.clone();
        let listed = self.to_ask();
        // (One that couldn't be asked and has gone, or has no settings any more, is nothing to tell.)
        self.searches.asked.retain(|each| !matches!(each.answer, Answer::Unreached(_)) || listed.iter().any(|(key, ..)| *key == each.key));
        for (key, name, client) in listed {
            match self.searches.asked.iter_mut().find(|each| each.key == key) {
                // (Or it can't be for another reason now.)
                Some(each) if matches!(each.answer, Answer::Unreached(_)) => each.answer = Answer::of(&client),
                Some(_) => continue,
                None => self.searches.asked.push(Asked { key: key.clone(), name, answer: Answer::of(&client) }),
            }
            if let Ok(client) = client {
                self.ask_one(key, client, &query, cx);
            }
        }
    }

    /// Asks each of your computers' boxes what the search finds there; one that can't be asked says
    /// why.
    pub(super) fn ask_everywhere(&mut self, cx: &mut Context<Self>) {
        let query = self.query.clone();
        let listed = self.to_ask();
        self.searches.tasks.clear();
        self.searches.asked = listed.iter().map(|(key, name, client)| Asked { key: key.clone(), name: name.clone(), answer: Answer::of(client) }).collect();
        for (key, _, client) in listed {
            if let Ok(client) = client {
                self.ask_one(key, client, &query, cx);
            }
        }
    }

    /// Asks one computer's box (at once where nothing is live); one that hasn't answered in time
    /// is said not to have, and what it says later still shows.
    fn ask_one(&mut self, key: String, client: BoxClient, query: &str, cx: &mut Context<Self>) {
        if !self.live {
            let answer = client.settings_search(query);
            self.answered(&key, query, answer);
            return;
        }
        let asking = query.to_owned();
        let late = (key.clone(), asking.clone());
        self.searches.tasks.push(cx.spawn(async move |this, cx| {
            let words = asking.clone();
            let answer = cx.background_executor().spawn(async move { client.settings_search(&words) }).await;
            this.update(cx, |this, cx| {
                this.answered(&key, &asking, answer);
                this.rebuild(cx);
            })
            .ok();
        }));
        self.searches.tasks.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WAIT).await;
            let (key, asking) = late;
            this.update(cx, |this, cx| {
                if this.query == asking
                    && let Some(each) = this.searches.asked.iter_mut().find(|each| each.key == key && matches!(each.answer, Answer::Asking))
                {
                    each.answer = Answer::None;
                    this.rebuild(cx);
                }
            })
            .ok();
        }));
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
    /// each computer's tabs; each computer that isn't in them, and why, after them.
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
                    Block::Note { .. } | Block::Asking { .. } | Block::Title(_) => {}
                }
            }
            let shared = home.into_iter().flat_map(|searched| &searched.found).filter(|each| layout::topic_with(&each.section, each.row.as_deref()) == Some(entry.id.as_str()));
            found.extend(shared.map(|each| found_row("", &place, each)));
            if !found.is_empty() {
                groups.push((entry.title.clone(), found));
            }
        }
        // Each computer's, by its tabs.
        for asked in &self.searches.asked {
            let Some(searched) = asked.searched() else { continue };
            let found: Vec<Found> = searched.found.iter().filter(|each| !layout::off_tabs(&each.section)).cloned().collect();
            for tab in layout::TABS {
                let place = box_key(&asked.key, tab.id);
                let rows: Vec<Row> = found.iter().filter(|each| layout::tab_for(&each.section, &searched.sections).is_some_and(|on| on.id == tab.id)).map(|each| found_row(&asked.key, &place, each)).collect();
                if !rows.is_empty() {
                    groups.push((format!("{} › {}", asked.name, tab.title), rows));
                }
            }
        }
        let elsewhere = self.found_elsewhere(&words);
        if !elsewhere.is_empty() {
            groups.push(("Elsewhere in Kuvo".into(), elsewhere));
        }
        let mut items = vec![Item::Title("Search".into(), None)];
        let asking = self.searches.asked.iter().any(|each| matches!(each.answer, Answer::Asking));
        if groups.is_empty() && !asking {
            items.push(Item::Nothing(self.query.clone()));
        }
        for (label, rows) in groups {
            items.push(Item::Group { label, words: String::new(), mark: None });
            let count = rows.len();
            items.extend(rows.into_iter().enumerate().map(|(ix, row)| Item::Row { row: Box::new(row), first: ix == 0, last: ix + 1 == count }));
        }
        if asking {
            items.push(Item::Note { key: "search-asking".into(), words: "Searching…".into(), busy: true, warning: false });
        }
        for asked in &self.searches.asked {
            let key = if asked.key.is_empty() { "here" } else { asked.key.as_str() };
            let (id, words, warning) = match &asked.answer {
                Answer::None => ("no-answer", format!("{} didn’t answer.", asked.name), true),
                Answer::Unreached(why) => ("unreached", why.clone(), false),
                Answer::Asking | Answer::Answered(_) => continue,
            };
            items.push(Item::Note { key: format!("search-{id}-{key}"), words, busy: false, warning });
        }
        items
    }

    /// What people look for in Settings and is somewhere else: where it is, opened from here where
    /// it can be.
    fn found_elsewhere(&self, words: &[&str]) -> Vec<Row> {
        let mut found = Vec::new();
        let named = has_all("keyboard shortcuts keys hotkeys keymap", words);
        if named || !super::keyboard::groups(&self.shortcuts, &self.query.to_lowercase()).is_empty() {
            let query = if named { String::new() } else { self.query.clone() };
            found.push(Row::new("found-shortcuts", "Keyboard shortcuts", "Help › Keyboard Shortcuts", Control::Opens(Act::Shortcuts(query))));
        }
        if has_all("what the activity card shows context wake-ups outputs subagents side chats processes customize", words) {
            found.push(Row::new("found-activity-card", "What the Activity card shows", "Customize, at the foot of the card in a session", Control::None));
        }
        if has_all("when a conversation is summarized summarize summarise compact context tokens", words) {
            found.push(Row::new("found-summarize", "When a conversation is summarized", "Context, on the Activity card in a session", Control::None));
        }
        if has_all("agents use the work queue sessions items status", words) {
            found.push(Row::new("found-use-work-queue", "Agents use the Work Queue", "The ⋯ menu of the Work Queue", Control::None));
        }
        found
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

    /// Accounts at the row of `account` (`account-agents-codex-cli`; empty: the first there) on
    /// `computer` (its key; empty: the window's), once it's read.
    pub(crate) fn reveal_account(&mut self, account: &str, computer: &str, cx: &mut Context<Self>) {
        self.leave_search(cx);
        self.asked_of_accounts = Some(super::AskedOfAccounts { account: account.to_owned(), computer: computer.to_owned() });
        self.do_asked_of_accounts(cx);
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
