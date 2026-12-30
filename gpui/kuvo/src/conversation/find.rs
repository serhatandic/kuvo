//! Find in conversation. The computer that has the conversation says where the words are in all of it,
//! back to its first message; a match is gone to wherever it is ([`super::stretch`]), and the text of
//! the rows shown says which of its message's words it is. A conversation that's here whole is looked
//! through here. Matches are numbered from the oldest, and Find starts at the newest.
use super::*;
use std::ops::Range;
use crate::queue::chat_references::Items;
use kuvo_box::messages::{Conversation, Found, Place};
use kuvo_ui::{Raised as _, TextField, TextFieldEvent, popover, text_field};
use kuvo_words::find::Words;
use selection::{Spot, UnitId};

gpui::actions!(conversation, [Find]);

/// How many messages a computer names in one answer.
const PLACES: usize = 500;
/// How long a search goes on before it's said.
const SLOW: Duration = Duration::from_millis(200);
/// How long after one that failed it's asked again.
const AGAIN: Duration = Duration::from_secs(2);

pub(super) struct Search {
    field: Entity<TextField>,
    _changes: Subscription,
    return_to: FocusHandle,
    /// Where the conversation was being read as Find opened (none: at its latest), to go back to once
    /// a match was gone to.
    return_at: Option<crate::yours::ReadAt>,
    went: bool,
    /// Who looks, for its computer: new words end the search before.
    by: String,
    // Keep displayed bytes across keystrokes. A streaming reply invalidates its own row.
    rows: HashMap<SharedString, Row>,
    items: Option<Rc<Items>>,
    dirty: bool,
    query: String,
    words: Option<Words>,
    /// The matches in the rows shown, by the message they're in.
    hits: Vec<(SharedString, Spot)>,
    answer: Answer,
    /// Messages newer than the last its computer looked through, looked through here: newest first.
    since: Vec<Place>,
    /// Which match it's at, from the newest, and that one: its message, and which of its matches from
    /// the last.
    at: usize,
    current: Option<(String, usize)>,
    /// The match is still to be brought into view.
    show: bool,
    /// The search on its way, and whether it's taking long.
    asking: Option<Task<()>>,
    slow: bool,
    /// It couldn't be asked, and may be by now: a moment later, or once its computer is back.
    waits: bool,
}

struct Row {
    revision: u64,
    text: Vec<(SharedString, UnitId, String)>,
}

enum Answer {
    /// Not looked through yet.
    None,
    /// What's here: all of it, or only what's loaded (its computer can't look, being from before).
    Here { places: Vec<Place>, whole: bool },
    There {
        found: Found,
        /// The newest message it looked through, and its newest places.
        until: Option<(String, u64)>,
        newest: Vec<Place>,
    },
    Failed,
}

impl Search {
    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// What `row` says changed with its revision the same: a command's output came.
    pub(super) fn row_changed(&mut self, row: &str) {
        self.rows.remove(row);
        self.dirty = true;
    }

    /// The same, for every row.
    pub(super) fn rows_changed(&mut self) {
        self.rows.clear();
        self.dirty = true;
    }

    /// The messages known to have matches, newest first, the matches in those newer than them, and
    /// how many there are in all.
    fn places(&self) -> (Vec<&Place>, usize, usize) {
        match &self.answer {
            Answer::None | Answer::Failed => (Vec::new(), 0, 0),
            Answer::Here { places, .. } => (places.iter().collect(), 0, places.iter().map(|place| place.count).sum()),
            Answer::There { found, newest, .. } => {
                let here = |id: &str| self.since.iter().any(|since| since.id == id);
                let came: usize = self.since.iter().map(|place| place.count).sum();
                let twice: usize = newest.iter().filter(|place| here(&place.id)).map(|place| place.count).sum();
                let total = (found.matches + came).saturating_sub(twice);
                let places = found.places.iter().filter(|place| !here(&place.id));
                if found.from == 0 {
                    (self.since.iter().filter(|place| place.count > 0).chain(places).collect(), 0, total)
                } else {
                    (places.collect(), (found.newer + came).saturating_sub(twice), total)
                }
            }
        }
    }

    fn total(&self) -> usize {
        self.places().2
    }

    /// The `at`th match from the newest: its message, and which of its matches from the last; none
    /// where that isn't among the messages named.
    fn match_at(&self, at: usize) -> Option<(String, usize)> {
        let (places, newer, _) = self.places();
        let mut left = at.checked_sub(newer)?;
        for place in places {
            if left < place.count {
                return Some((place.id.clone(), left));
            }
            left -= place.count;
        }
        None
    }

    /// Where match `nth` of message `id` is now, from the newest.
    fn position(&self, id: &str, nth: usize) -> Option<usize> {
        let (places, mut newer, _) = self.places();
        for place in places {
            if place.id == id {
                return Some(newer + nth.min(place.count.saturating_sub(1)));
            }
            newer += place.count;
        }
        None
    }

    /// Where the match is drawn, once its message is shown.
    pub(super) fn spot(&self) -> Option<Spot> {
        let (message, nth) = self.current.as_ref()?;
        let hits: Vec<_> = self.hits.iter().filter(|(of, _)| of.as_ref() == message).collect();
        // (Its message says it there as its computer has it; one changed since has what's left.)
        hits.len().checked_sub(1).map(|last| hits[last.saturating_sub(*nth)].1.clone())
    }
}

pub(super) fn inset() -> gpui::Pixels {
    space::S3 + ButtonSize::Small.height() + popover::content_side() * 2.
}

/// The newest message that's done, and its revision: what's found is looked for again past it.
pub(super) fn settled(conversation: &Conversation) -> Option<(String, u64)> {
    let done = conversation.messages.iter().rev().find(|message| !matches!(message, Message::Assistant(step) if step.time.completed.is_none()))?;
    Some((done.id().to_owned(), conversation.revision(done.id())))
}

/// Where `text` says `words`. (A Work Queue item's chip shows its title too, which nobody wrote.)
fn matches_in(words: &Words, text: &str) -> Vec<Range<usize>> {
    let mut found = words.find(text);
    if text.contains('#') {
        for chip in kuvo_ui::markdown::item_labels(text) {
            found.retain(|hit| hit.end <= chip.number_range.end || hit.start >= chip.range.end);
        }
    }
    found
}

impl ConversationView {
    pub(super) fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let field = cx.new(|cx| TextField::new(cx).bare().placeholder("Find in conversation"));
            let changes = cx.subscribe(&field, |_, _, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    cx.notify();
                }
            });
            self.search = Some(Search {
                field, _changes: changes, return_to: window.focused(cx).unwrap_or_else(|| self.focus_handle(cx)),
                return_at: self.read_at(), went: false, by: kuvo_box::BoxClient::new_id(),
                rows: HashMap::new(), items: None, dirty: true, query: String::new(), words: None,
                hits: Vec::new(), answer: Answer::None, since: Vec::new(), at: 0, current: None, show: false, asking: None, slow: false, waits: false,
            });
        }
        let field = &self.search.as_ref().unwrap().field;
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |field, cx| field.select_range(0..field.text().len(), cx));
        self.selection.put_card_away();
        cx.notify();
    }

    /// Closed, the reader staying at the match (`back`: where they were before Find took them there,
    /// unless they've scrolled since and read on here).
    fn close_find(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.search.take() {
            self.selection.highlight_matches(HashMap::new());
            self.list.leave_line();
            window.focus(&search.return_to, cx);
            if back && search.went && !self.list.has_moved() {
                match &search.return_at {
                    Some(at) => self.read_from(at, cx),
                    None => self.show_newest(cx),
                }
            }
            cx.notify();
        }
    }

    /// One match on: an older one, or a newer. Past the oldest is the newest, and past the newest the
    /// oldest.
    fn step_match(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else { return };
        let count = search.total();
        if count == 0 { return }
        search.at = (search.at + if older { 1 } else { count - 1 }) % count;
        self.go_to_match(cx);
        self.show_match(cx);
        cx.notify();
    }

    /// Goes to the match it's at, once the message it's in is known.
    fn go_to_match(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else { return };
        search.current = search.match_at(search.at);
        search.show = search.current.is_some();
        if search.current.is_none() && let Answer::There { found, .. } = &search.answer {
            let from = if search.at == 0 {
                0
            } else if search.at + 1 == search.total() {
                found.messages.saturating_sub(PLACES)
            } else if search.at < found.newer {
                found.from.saturating_sub(PLACES)
            } else {
                found.from + found.places.len()
            };
            self.ask_where(from, cx);
        }
    }

    /// Asks the conversation's computer where the words are, from the `from`th message on.
    fn ask_where(&mut self, from: usize, cx: &mut Context<Self>) {
        let reader = self.reader();
        let until = self.beside().map_or_else(|| self.settled.clone(), settled);
        let Some(search) = self.search.as_mut() else { return };
        let Some(reader) = reader else { return };
        let (words, by) = (search.query.clone(), search.by.clone());
        (search.slow, search.waits) = (false, false);
        search.asking = Some(cx.spawn(async move |this, cx| {
            let asked = cx.background_executor().spawn(async move { reader.find(&words, &by, from) });
            let late = cx.background_executor().timer(SLOW);
            let slow = this.clone();
            let mut waiting = cx.clone();
            let _late = cx.foreground_executor().spawn(async move {
                late.await;
                slow.update(&mut waiting, |this, cx| {
                    if let Some(search) = &mut this.search {
                        search.slow = true;
                        cx.notify();
                    }
                }).ok();
            });
            let answer = asked.await;
            this.update(cx, |this, cx| {
                let Some(search) = &mut this.search else { return };
                search.asking = None;
                search.slow = false;
                search.dirty = true;
                search.answer = match answer {
                    Ok(Some(found)) => {
                        let newest = match &mut search.answer {
                            Answer::There { newest, .. } if from > 0 => std::mem::take(newest),
                            _ => found.places.iter().take(PLACES).cloned().collect(),
                        };
                        Answer::There { found, until, newest }
                    }
                    Ok(None) => Answer::Here { places: Vec::new(), whole: false },
                    Err(_) => {
                        search.asking = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(AGAIN).await;
                            this.update(cx, |this, cx| {
                                if let Some(search) = &mut this.search {
                                    (search.asking, search.waits, search.dirty) = (None, true, true);
                                    cx.notify();
                                }
                            }).ok();
                        }));
                        Answer::Failed
                    }
                };
                cx.notify();
            }).ok();
        }));
    }

    /// Brings `spot` into view with the next frame drawn, which measures its line before it's placed:
    /// no frame shows anything in between. A match (`find`) stays there while messages come.
    fn reveal_spot(&mut self, mut spot: Spot, find: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.entries.iter().position(|entry| entry.key() == spot.unit.row.as_ref()) else { return };
        if find {
            let folds = entries::search_folds(&self.entries[ix], Some(&spot.unit.path));
            let opened: Vec<Fold> = folds.into_iter().filter(|fold| self.open.insert(fold.clone())).collect();
            if !opened.is_empty() {
                self.follow_outputs(cx);
                for fold in &opened {
                    self.fold_changed(fold);
                }
                self.find_pictures();
                self.read_pictures(cx);
            }
            self.selection.activate_match(spot.clone());
            // (Where a line wraps is also the end of the one before: inside its first character.)
            spot.offset += 1;
        }
        self.list.show_line(spot, find);
    }

    pub(super) fn transcript_keys(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" && self.search.is_some() {
            self.close_find(true, window, cx);
            cx.stop_propagation();
        } else if self.transcript.is_focused(window) && event.keystroke.modifiers == gpui::Modifiers::shift()
            && matches!(key, "left" | "right" | "up" | "down")
            && let Some(head) = self.selection.extend(key, &self.units())
        {
            self.reveal_spot(head, false, cx);
            cx.stop_propagation();
            cx.notify();
        } else {
            crate::composer::dock::tab(&self.composer, std::slice::from_ref(&self.asks), event, window, cx);
        }
    }

    /// The matches in the rows shown, each row looked through again only as it changes.
    fn look_here(&mut self) {
        let Some(search) = self.search.as_mut() else { return };
        search.hits.clear();
        let mut highlights = HashMap::new();
        if let Some(words) = &search.words {
            let shown: HashSet<&str> = self.entries.iter().map(Entry::key).collect();
            search.rows.retain(|row, _| shown.contains(row.as_ref()));
            for (entry, &revision) in self.entries.iter().zip(&self.revisions) {
                let row = SharedString::from(entry.key().to_owned());
                if !search.rows.get(&row).is_some_and(|cached| cached.revision == revision) || matches!(entry, Entry::Outgoing { .. }) {
                    let opened = entries::search_folds(entry, None);
                    let text = entries::units(entry, &opened, search.items.as_deref()).into_iter()
                        .map(|unit| (entries::message_at(entry, &unit.path).to_owned().into(), UnitId::new(row.clone(), &unit.path), unit.text)).collect();
                    search.rows.insert(row.clone(), Row { revision, text });
                }
                for (message, id, text) in &search.rows[&row].text {
                    for hit in matches_in(words, text) {
                        search.hits.push((message.clone(), Spot::new(id.clone(), hit.start)));
                        highlights.entry(id.clone()).or_insert_with(Vec::new).push(hit);
                    }
                }
            }
        }
        self.selection.highlight_matches(highlights);
    }

    /// The messages newer than `until`, with how often each says the words: newest first.
    fn count_since(&self, until: Option<&(String, u64)>) -> Vec<Place> {
        let Some(search) = &self.search else { return Vec::new() };
        let (Some(words), Some((until, _))) = (&search.words, until) else { return Vec::new() };
        let Some(live) = self.beside() else {
            let Some(at) = self.message_ids.iter().position(|id| id == until) else { return Vec::new() };
            return self.message_ids[at + 1..].iter().rev().map(|id| Place { id: id.clone(), count: search.hits.iter().filter(|(of, _)| of.as_ref() == id).count() }).collect();
        };
        let Some(at) = live.messages.iter().position(|message| message.id() == until) else { return Vec::new() };
        let mut newer = Conversation::new(&live.session, live.place);
        newer.messages = live.messages[at + 1..].to_vec();
        let mut places: Vec<Place> = newer.messages.iter().rev().map(|message| Place { id: message.id().to_owned(), count: 0 }).collect();
        let (rows, _) = if self.bot.is_some() { entries::bot_entries(newer) } else { entries::entries(newer) };
        for entry in &rows {
            for unit in entries::units(entry, &entries::search_folds(entry, None), search.items.as_deref()) {
                let count = matches_in(words, &unit.text).len();
                if let Some(place) = places.iter_mut().find(|place| place.id == entries::message_at(entry, &unit.path)) {
                    place.count += count;
                }
            }
        }
        places
    }

    fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        let whole = self.read && self.earlier.is_none() && self.back.is_none();
        let items = self.chat_references.items();
        let reads = self.reader().is_some();
        let away = self.away.is_some() || self.problem.is_some() || self.cached;
        let Some(search) = self.search.as_mut() else { return };
        let query = search.field.read(cx).text();
        let changed = query != search.query;
        if changed {
            search.query = query.to_owned();
            search.words = Words::new(query);
            (search.answer, search.asking, search.since) = (Answer::None, None, Vec::new());
            (search.at, search.current, search.show) = (0, None, false);
            search.dirty = true;
        }
        if items.as_ref().map(Rc::as_ptr) != search.items.as_ref().map(Rc::as_ptr) {
            search.rows.clear();
            search.items = items;
            search.dirty = true;
        }
        if !std::mem::take(&mut search.dirty) {
            return;
        }
        self.look_here();
        let Some(search) = self.search.as_mut() else { return };
        if search.words.is_none() {
            return;
        }
        let first = search.current.is_none();
        let here = |hits: &[(SharedString, Spot)]| {
            let mut places: Vec<Place> = Vec::new();
            for (message, _) in hits.iter().rev() {
                match places.iter_mut().find(|place| place.id == message.as_ref()) {
                    Some(place) => place.count += 1,
                    None => places.push(Place { id: message.to_string(), count: 1 }),
                }
            }
            places
        };
        if whole {
            search.asking = None;
            search.answer = Answer::Here { places: here(&search.hits), whole: true };
        } else if let Answer::Here { places, whole: was @ false } = &mut search.answer {
            *places = here(&search.hits);
            *was = false;
        } else if !self.read {
            return;
        } else if !reads && self.follow.is_none() {
            search.answer = Answer::Here { places: here(&search.hits), whole: false };
        } else {
            let until = match &search.answer {
                Answer::There { until, .. } => Some(until.clone()),
                _ => None,
            };
            let since = self.count_since(until.as_ref().and_then(Option::as_ref));
            let now = self.beside().map_or_else(|| self.settled.clone(), settled);
            let Some(search) = self.search.as_mut() else { return };
            search.since = since;
            search.waits |= away && matches!(search.answer, Answer::Failed);
            // (Asked again once what it looked through isn't all that's done any more, and once a
            // computer that wasn't answering is back.)
            let ask = match &search.answer {
                Answer::Failed => search.waits && !away,
                Answer::There { .. } => until != Some(now),
                _ => true,
            };
            if ask && search.asking.is_none() {
                match (reads && !away, &search.answer) {
                    (true, _) => {
                        let from = match &search.answer { Answer::There { found, .. } => found.from, _ => 0 };
                        self.ask_where(from, cx);
                    }
                    (false, Answer::There { .. }) => {}
                    (false, _) => search.answer = Answer::Failed,
                }
            }
        }
        let Some(search) = self.search.as_mut() else { return };
        // The match it's at stays the same one as others come and go. (One further on than the
        // messages named so far: now they are.)
        let total = search.total();
        if total == 0 {
            search.current = None;
            return;
        }
        match search.current.as_ref().and_then(|(id, nth)| search.position(id, *nth)) {
            Some(at) => search.at = at,
            None => {
                search.at = search.at.min(total - 1);
                if first || search.asking.is_none() {
                    self.go_to_match(cx);
                }
            }
        }
        self.show_match(cx);
    }

    /// Brings the match it's at into view: at once where its message is shown, else once that's read.
    fn show_match(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else { return };
        let Some((message, _)) = search.current.clone() else { return };
        let spot = search.spot();
        if !search.show {
            if let Some(spot) = spot {
                self.selection.activate_match(spot);
            }
            return;
        }
        if let Some(spot) = spot {
            (search.show, search.went) = (false, true);
            self.reveal_spot(spot, true, cx);
            self.list.note_place();
        } else if self.going.is_none() || self.list.pending_reveal().is_none_or(|(row, _)| row != message) {
            search.went = true;
            self.list.note_place();
            self.reveal_message(&message, cx);
            // (Shown already, but not its words: as near as it gets.)
            if self.list.pending_reveal().is_none() && let Some(search) = self.search.as_mut() {
                search.show = false;
            }
        }
    }

    pub(super) fn find_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.refresh_matches(cx);
        let search = self.search.as_ref()?;
        let count = search.total();
        let current = if count == 0 { 0 } else { count - search.at.min(count - 1) };
        let loaded = matches!(search.answer, Answer::Here { whole: false, .. });
        let cant_show = self.going_failed.is_some() && search.show;
        // (One that sleeps isn't offline: what isn't kept here can't be searched while it does.)
        let offline = !self.client.asleep();
        let label = if search.words.is_none() {
            String::new()
        } else if cant_show {
            if offline && (self.away.is_some() || self.problem.is_some()) { "Offline".into() } else { "Couldn’t show it".into() }
        } else {
            match &search.answer {
                Answer::None if !self.read || search.slow => "Searching…".into(),
                Answer::None => String::new(),
                Answer::Failed if offline && (self.away.is_some() || self.problem.is_some() || self.cached) => "Offline".into(),
                Answer::Failed => "Couldn’t search".into(),
                _ if count == 0 && loaded => "No matches loaded".into(),
                _ if count == 0 => "No matches".into(),
                _ if loaded => format!("{current} of {count} loaded"),
                _ => format!("{current} of {count}"),
            }
        };
        let step = |id: &'static str, icon, title: &'static str, keys: &'static str, older, cx: &mut Context<Self>| {
            Button::icon_only(id, icon, title).ghost().size(ButtonSize::Small).tooltip_keys(keys).disabled(count == 0)
                .on_click(cx.listener(move |this, _, _, cx| this.step_match(older, cx)))
        };
        let (up, down) = (if current == 1 { "Newest match" } else { "Older match" }, if current == count { "Oldest match" } else { "Newer match" });
        Some(div()
            .id("conversation-find")
            .debug_selector(|| "conversation-find".into())
            .absolute().right(space::S3).top(space::S3).w(popover::CARD_WIDTH).max_w_full()
            .occlude().popover_surface(cx).pl(popover::content_side())
            .flex().items_center().gap(space::S1)
            .capture_action(cx.listener(|this, _: &text_field::Enter, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &text_field::NewLine, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &text_field::Cancel, window, cx| {
                this.close_find(true, window, cx);
                cx.stop_propagation();
            }))
            .child(div().flex_1().min_w_0().child(search.field.clone()))
            .child(div().debug_selector(move || format!("find-{current}-of-{count}"))
                .max_w(gpui::relative(0.5)).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_faint)
                .when(cant_show, |count| count.child(div().debug_selector(|| "find-cant-show".into()).size_0()))
                .child(label))
            .child(step("find-prev", IconName::ArrowUp, up, "↵", true, cx))
            .child(step("find-next", IconName::ArrowDown, down, "⇧↵", false, cx))
            .child(Button::icon_only("find-close", IconName::Close, "Close Find").ghost().size(ButtonSize::Small)
                .on_click(cx.listener(|this, _, window, cx| this.close_find(false, window, cx))))
            .into_any_element())
    }
}
