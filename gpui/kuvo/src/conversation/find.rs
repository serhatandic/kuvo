//! Find works on the text of the selection units, in reading order. The list only lays
//! out a window into those units, so navigation is by row first, then by shaped line.
use super::*;
use crate::queue::chat_references::Items;
use kuvo_ui::{Raised as _, TextField, TextFieldEvent, popover, text_field};
use selection::{Spot, UnitId};

gpui::actions!(conversation, [Find]);

pub(super) struct Search {
    field: Entity<TextField>,
    _changes: Subscription,
    return_to: FocusHandle,
    // Keep displayed bytes across keystrokes. A streaming reply invalidates its own row.
    rows: HashMap<SharedString, Row>,
    items: Option<Rc<Items>>,
    dirty: bool,
    query: String,
    hits: Vec<Spot>,
    current: usize,
    failed: bool,
}

struct Row {
    revision: u64,
    text: Vec<(UnitId, String)>,
}

impl Search {
    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn active(&self) -> Option<&Spot> {
        self.hits.get(self.current)
    }
}

pub(super) fn inset() -> gpui::Pixels {
    space::S3 + ButtonSize::Small.height() + popover::content_side() * 2.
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
                rows: HashMap::new(), items: None, dirty: true, query: String::new(),
                hits: Vec::new(), current: 0, failed: false,
            });
        }
        let field = &self.search.as_ref().unwrap().field;
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |field, cx| field.select_range(0..field.text().len(), cx));
        self.selection.put_card_away();
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.search.take() {
            self.selection.highlight_matches(HashMap::new());
            window.focus(&search.return_to, cx);
            cx.notify();
        }
    }

    fn step_match(&mut self, previous: bool, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else { return };
        let count = search.hits.len();
        if count == 0 { return }
        search.current = (search.current + if previous { count - 1 } else { 1 }) % count;
        let spot = search.hits[search.current].clone();
        self.reveal_spot(spot, true);
        cx.notify();
    }

    fn reveal_spot(&mut self, spot: Spot, find: bool) {
        let Some(ix) = self.entries.iter().position(|entry| entry.key() == spot.unit.row.as_ref()) else { return };
        if find {
            let folds = entries::search_folds(&self.entries[ix], Some(&spot.unit.path));
            self.open.extend(entries::quiet_around(&self.entries, ix));
            for fold in folds {
                if self.open.insert(fold.clone()) {
                    self.fold_changed(&fold);
                }
            }
            self.selection.activate_match(spot.clone());
        }
        // Anchor a newly opened block by row before measuring its line. While following
        // the tail the list may otherwise measure the line from the end of the chat.
        if find || self.selection.point_for(&spot.unit, spot.offset).is_none() {
            self.list.request_reveal(spot.unit.row.to_string(), px(0.));
            self.list.reveal_at(ix);
        }
        let top = if self.search.is_some() { inset() } else { px(0.) };
        self.selection.reveal(spot, top, self.list.bottom_inset());
    }

    pub(super) fn transcript_keys(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" && self.search.is_some() {
            self.close_find(window, cx);
            cx.stop_propagation();
        } else if self.transcript.is_focused(window) && event.keystroke.modifiers == gpui::Modifiers::shift()
            && matches!(key, "left" | "right" | "up" | "down")
            && let Some(head) = self.selection.extend(key, &self.units())
        {
            self.reveal_spot(head, false);
            cx.stop_propagation();
            cx.notify();
        } else {
            crate::composer::dock::tab(&self.composer, std::slice::from_ref(&self.asks), event, window, cx);
        }
    }

    fn refresh_matches(&mut self, cx: &App) {
        let Some(search) = self.search.as_mut() else { return };
        let query = search.field.read(cx).text();
        let changed = query != search.query;
        let items = self.chat_references.items();
        if !changed && !search.dirty && items.as_ref().map(Rc::as_ptr) == search.items.as_ref().map(Rc::as_ptr) {
            return;
        }
        if items.as_ref().map(Rc::as_ptr) != search.items.as_ref().map(Rc::as_ptr) {
            search.rows.clear();
            search.items = items;
        }
        let old = search.active().cloned();
        search.query = query.to_owned();
        search.hits.clear();
        search.current = 0;
        search.failed = false;
        search.dirty = false;
        let mut highlights = HashMap::new();
        if !query.is_empty() && self.read && self.earlier.is_none() {
            // A literal query. Unicode case folding must still yield offsets in the original text.
            if let Ok(pattern) = regex::RegexBuilder::new(&regex::escape(query)).case_insensitive(true).build() {
                for (entry, &revision) in self.entries.iter().zip(&self.revisions) {
                    // (A bot's line while it works opens nothing: what it did is found once it's done.)
                    if self.bot.is_some() && matches!(entry, Entry::Working(_)) { continue; }
                    let row = SharedString::from(entry.key().to_owned());
                    if !search.rows.get(&row).is_some_and(|cached| cached.revision == revision) || matches!(entry, Entry::Outgoing { .. } | Entry::Working(_)) {
                        let opened = entries::search_folds(entry, None);
                        let text = entries::units(entry, &opened, search.items.as_deref()).into_iter()
                            .map(|unit| (UnitId::new(row.clone(), &unit.path), unit.text)).collect();
                        search.rows.insert(row.clone(), Row { revision, text });
                    }
                    for (id, text) in &search.rows[&row].text {
                        for hit in pattern.find_iter(text) {
                            search.hits.push(Spot::new(id.clone(), hit.start()));
                            highlights.entry(id.clone()).or_insert_with(Vec::new).push(hit.range());
                        }
                    }
                }
            } else {
                search.failed = true;
            }
        }
        self.selection.highlight_matches(highlights);
        if !changed && let Some(index) = search.hits.iter().position(|hit| Some(hit) == old.as_ref()) {
            search.current = index;
        }
        if let Some(hit) = search.active().cloned() {
            if Some(&hit) != old.as_ref() {
                self.reveal_spot(hit, true);
            } else {
                self.selection.activate_match(hit);
            }
        }
    }

    pub(super) fn find_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.refresh_matches(cx);
        let search = self.search.as_ref()?;
        let count = search.hits.len();
        let current = if count == 0 { 0 } else { search.current + 1 };
        let label = if search.query.is_empty() {
            String::new()
        } else if self.earlier_failed.is_some() {
            "Earlier messages unavailable".into()
        } else if self.problem.is_some() || self.away.is_some() {
            "Offline".into()
        } else if !self.read || self.earlier.is_some() {
            self.ask_earlier();
            "Searching…".into()
        } else if search.failed {
            "Shorten the search".into()
        } else if count == 0 {
            "No matches".into()
        } else {
            format!("{current} of {count}")
        };
        let step = |id: &'static str, icon, title: &'static str, keys: &'static str, previous, cx: &mut Context<Self>| {
            Button::icon_only(id, icon, title).ghost().size(ButtonSize::Small).tooltip_keys(keys).disabled(count == 0)
                .on_click(cx.listener(move |this, _, _, cx| this.step_match(previous, cx)))
        };
        Some(div()
            .id("conversation-find")
            .debug_selector(|| "conversation-find".into())
            .absolute().right(space::S3).top(space::S3).w(popover::CARD_WIDTH).max_w_full()
            .occlude().popover_surface(cx).pl(popover::content_side())
            .flex().items_center().gap(space::S1)
            .capture_action(cx.listener(|this, _: &text_field::Enter, _, cx| {
                this.step_match(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &text_field::NewLine, _, cx| {
                this.step_match(true, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &text_field::Cancel, window, cx| {
                this.close_find(window, cx);
                cx.stop_propagation();
            }))
            .child(div().flex_1().min_w_0().child(search.field.clone()))
            .child(div().debug_selector(move || format!("find-{current}-of-{count}"))
                .max_w(gpui::relative(0.5)).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_faint).child(label))
            .child(step("find-prev", IconName::ArrowUp, "Previous match", "⇧↵", true, cx))
            .child(step("find-next", IconName::ArrowDown, "Next match", "↵", false, cx))
            .child(Button::icon_only("find-close", IconName::Close, "Close Find").ghost().size(ButtonSize::Small)
                .tooltip_keys("Esc").on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))))
            .into_any_element())
    }
}
