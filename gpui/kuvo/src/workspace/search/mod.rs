//! The one search for everything: bots, group chats, sessions (archived ones too), the Work Queue
//! and the window's places, opened from anywhere with ⌘K.
//!
//! Names this window lists are found as they're typed. Once typing pauses its box is asked, once
//! for a pause and never while it's closed: for the names this window doesn't list, from the box's
//! own copies (`kuvo/setup/find`), then from three characters for what was said, which the box asks
//! of the computers that answer. What comes later goes under what's shown, so no row moves away
//! from the pointer or the highlight.

mod finds;
mod results;
mod view;

use std::collections::HashMap;

use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, KeyBinding, ScrollHandle, Subscription, Task, Window, actions};
use kuvo_box::search::{Named, SEARCHED_FROM, SearchAnswer};
use kuvo_box::{BoxClient, messages::Location};
use kuvo_ui::{TextField, TextFieldEvent};

use self::results::{Face, Heading, Opens, Results, Row};
use super::{SEARCH_MOST, SEARCH_PAUSE, Workspace};
use crate::{area::Area, group_chats};

actions!(search, [OpenSearch, Next, Previous, Open, Close]);

const CONTEXT: &str = "Search";
const PROMPT: &str = "Search bots, sessions and everything else";

pub fn bind_keys(cx: &mut App) {
    let field = format!("{CONTEXT} > {}", kuvo_ui::text_field::CONTEXT);
    let field = Some(field.as_str());
    cx.bind_keys([
        KeyBinding::new("cmd-k", OpenSearch, Some("Workspace")),
        KeyBinding::new("down", Next, field),
        KeyBinding::new("up", Previous, field),
        KeyBinding::new("enter", Open, field),
        KeyBinding::new("escape", Close, field),
    ]);
}

/// How something asked of the box stands.
#[derive(Clone, Debug, PartialEq)]
enum Asked<T> {
    /// Not looked for: too few characters, or an older Kuvo that can't be asked.
    No,
    Waiting,
    Ready(T),
    Failed,
}

impl<T> Asked<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Asked::Ready(answer) => Some(answer),
            _ => None,
        }
    }
}

pub(super) struct Search {
    field: Entity<TextField>,
    before: Option<FocusHandle>,
    query: String,
    results: Results,
    /// The highlighted row's key (none: the first).
    selected: Option<String>,
    scroll: ScrollHandle,
    named: Asked<Named>,
    said: Asked<SearchAnswer>,
    /// How far the lists were read when the names were looked for in them.
    read: (bool, Vec<String>),
    /// Why the row last pressed didn't open.
    problem: Option<String>,
    /// Return was pressed before anything was found: the first row opens as it comes.
    open_first: bool,
    /// The agents' marks, by session (none: not known).
    marks: HashMap<String, Option<String>>,
    /// What was last said to a screen reader.
    told: Option<String>,
    asking: Option<Task<()>>,
    reading_marks: Option<Task<()>>,
    opening: Option<Task<()>>,
    _input: Subscription,
}

/// What stands between a row and what it opens.
enum Way {
    Clear,
    Gone,
    /// Its computer isn't answering.
    Away(String),
}

impl Workspace {
    /// Opens the search (one open already takes the keyboard again).
    pub fn open_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<TextField>> {
        if self.first_run().is_some() || self.awaits_box() {
            return None;
        }
        if let Some(search) = &self.quick_search {
            window.focus(&search.field.focus_handle(cx), cx);
            return Some(search.field.clone());
        }
        self.read_been(cx);
        let field = cx.new(|cx| TextField::new(cx).bare().placeholder(PROMPT));
        let before = window.focused(cx);
        let input = cx.subscribe_in(&field, window, |this, _, event: &TextFieldEvent, window, cx| {
            if matches!(event, TextFieldEvent::Changed) {
                this.quick_search_changed(window, cx);
            }
        });
        window.focus(&field.focus_handle(cx), cx);
        self.quick_search = Some(Search {
            field: field.clone(),
            before,
            query: String::new(),
            results: Results::default(),
            selected: None,
            scroll: ScrollHandle::new(),
            named: Asked::No,
            said: Asked::No,
            read: Default::default(),
            problem: None,
            open_first: false,
            marks: HashMap::new(),
            told: None,
            asking: None,
            reading_marks: None,
            opening: None,
            _input: input,
        });
        self.search_afresh(window, cx);
        Some(field)
    }

    /// Puts it away where the window has nothing to search: the first run, a box not reached yet.
    pub(super) fn dismiss_hidden_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_search.is_none() {
            return;
        }
        let focus = match self.first_run() {
            Some(run) => run.focus_handle(cx),
            None if self.awaits_box() => self.focus.clone(),
            None => return,
        };
        self.quick_search = None;
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_quick_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (What it asked for and what it follows go with it.)
        if let Some(search) = self.quick_search.take() {
            window.focus(search.before.as_ref().unwrap_or(&self.focus), cx);
            cx.notify();
        }
    }

    fn quick_search_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        let query = search.field.read(cx).text().trim().to_owned();
        if query != search.query {
            search.query = query;
            self.search_afresh(window, cx);
        }
    }

    /// Looks for what's typed now: the names at once, the rest of the box once typing pauses.
    fn search_afresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        search.selected = None;
        search.scroll.scroll_to_item(0);
        search.problem = None;
        search.open_first = false;
        search.opening = None;
        search.told = None;
        search.named = Asked::Waiting;
        search.said = if search.query.chars().count() >= SEARCHED_FROM { Asked::Waiting } else { Asked::No };
        self.find_names(cx);
        self.ask_search(true, window, cx);
        cx.notify();
    }

    /// The rows for what's typed, from the lists as they are now and what the box said already.
    fn find_names(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.quick_search else { return };
        let mut results = if search.query.is_empty() {
            let mut results = Results::default();
            results.add(Heading::Waiting, self.waiting_hits(cx), 0);
            results
        } else {
            self.named_here(&search.query, cx)
        };
        let read = (self.names_read(cx), self.names_pending(cx));
        if search.named != Asked::Waiting {
            self.add_names_to(&mut results, search, read.0, cx);
        }
        if let Some(answer) = search.said.ready() {
            self.add_said(&mut results, &answer.results, cx);
        }
        if let Some(search) = &mut self.quick_search {
            search.results = results;
            search.read = read;
        }
    }

    /// Under the names of this window's own lists, those the box found; with nothing typed, what
    /// waits in the Work Queue and then where the window was.
    fn add_names_to(&self, results: &mut Results, search: &Search, read: bool, cx: &App) {
        let named = search.named.ready();
        if !search.query.is_empty() {
            if let Some(named) = named {
                self.add_named(results, named, cx);
            }
            return;
        }
        if let Some(named) = named {
            results.add(Heading::Waiting, Self::item_hits(&named.items), named.items_found.saturating_sub(named.items.len()));
        }
        results.add(Heading::Been, self.been_hits(named, results, cx), 0);
        // (Only once it's known that nothing waits.)
        if results.is_empty() && read {
            results.add(Heading::GoTo, Self::first_places(), 0);
        }
    }

    /// Asks the box: for names (`names`), then for what was said, where enough is typed.
    fn ask_search(&mut self, names: bool, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(feature = "stand-in")]
        if self.search_held {
            return;
        }
        let Some(search) = &self.quick_search else { return };
        let (query, said) = (search.query.clone(), search.said == Asked::Waiting);
        let ids = if query.is_empty() { self.been_ids() } else { Vec::new() };
        let client = self.client.clone();
        if !self.live {
            // Tests and shots receive the stand-in's answers at once.
            if names {
                self.take_named(client.find_named(&query, &ids), window, cx);
            }
            if said {
                self.take_said(client.search_setup(&query, SEARCH_MOST), window, cx);
            }
            return;
        }
        let asking = cx.spawn_in(window, async move |this, cx| {
            let background = cx.background_executor().clone();
            if names && !query.is_empty() {
                background.timer(SEARCH_PAUSE).await;
            }
            let found = said.then(|| {
                let (client, query) = (client.clone(), query.clone());
                background.spawn(async move { client.search_setup(&query, SEARCH_MOST) })
            });
            if names {
                let named = background.spawn(async move { client.find_named(&query, &ids) }).await;
                this.update_in(cx, |this, window, cx| this.take_named(named, window, cx)).ok();
            }
            if let Some(found) = found {
                let found = found.await;
                this.update_in(cx, |this, window, cx| this.take_said(found, window, cx)).ok();
            }
        });
        if let Some(search) = &mut self.quick_search {
            search.asking = Some(asking);
        }
    }

    fn take_named(&mut self, named: kuvo_box::Result<Option<Named>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        search.named = match named {
            Ok(Some(named)) => Asked::Ready(named),
            Ok(None) => Asked::No,
            Err(_) => Asked::Failed,
        };
        let mut results = std::mem::take(&mut search.results);
        if let Some(search) = &self.quick_search {
            self.add_names_to(&mut results, search, search.read.0, cx);
        }
        self.search_grew(results, window, cx);
    }

    fn take_said(&mut self, said: kuvo_box::Result<SearchAnswer>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        let mut results = std::mem::take(&mut search.results);
        match said {
            Ok(answer) => {
                search.said = Asked::Ready(answer.clone());
                self.add_said(&mut results, &answer.results, cx);
            }
            Err(_) => search.said = Asked::Failed,
        }
        self.search_grew(results, window, cx);
    }

    fn search_grew(&mut self, results: Results, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        search.results = results;
        let open_first = std::mem::take(&mut search.open_first);
        if open_first {
            self.open_highlighted(window, cx);
        }
        self.read_marks(cx);
        self.tell_search(cx);
        cx.notify();
    }

    /// As it's drawn: a list read, or a computer's first copy come, since the names were looked for.
    fn follow_lists(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.quick_search else { return };
        if search.read != (self.names_read(cx), self.names_pending(cx)) {
            // (The highlight stays on its row, wherever that is now.)
            self.find_names(cx);
            self.read_marks(cx);
        }
    }

    /// Searches the conversations again, after they couldn't be.
    fn search_said_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        search.said = Asked::Waiting;
        search.told = None;
        self.ask_search(false, window, cx);
        cx.notify();
    }

    /// Which agent each session shown runs on, for its mark: each asked for once.
    fn read_marks(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.quick_search else { return };
        let ids: Vec<String> = search
            .results
            .rows()
            .into_iter()
            .filter_map(|row| match row {
                Row::Hit(_, hit) => match &hit.face {
                    Face::Session(id) if !search.marks.contains_key(id) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let client = self.client.clone();
        let asked = ids.clone();
        let read = move || client.session_models(&asked.iter().map(String::as_str).collect::<Vec<_>>());
        if !self.live {
            self.take_marks(ids, read(), cx);
            return;
        }
        let read = cx.background_executor().spawn(async move { read() });
        let task = cx.spawn(async move |this, cx| {
            let states = read.await;
            this.update(cx, |this, cx| this.take_marks(ids, states, cx)).ok();
        });
        if let Some(search) = &mut self.quick_search {
            search.reading_marks = Some(task);
        }
    }

    fn take_marks(&mut self, ids: Vec<String>, states: kuvo_box::Result<HashMap<String, kuvo_box::models::ModelState>>, cx: &mut Context<Self>) {
        let (Some(search), Ok(states)) = (&mut self.quick_search, states) else { return };
        search.marks.extend(ids.into_iter().map(|id| {
            let agent = states.get(&id).and_then(|state| state.provider.clone());
            (id, agent)
        }));
        cx.notify();
    }

    fn move_quick_search(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        let rows = search.results.rows();
        let walked: Vec<usize> = (0..rows.len()).filter(|ix| rows[*ix].is_walked()).collect();
        if walked.is_empty() {
            return;
        }
        let now = walked.iter().position(|ix| Some(rows[*ix].key()) == search.selected).unwrap_or(0);
        let ix = walked[(now as isize + by).rem_euclid(walked.len() as isize) as usize];
        search.selected = Some(rows[ix].key());
        search.scroll.scroll_to_item(ix);
        cx.notify();
    }

    fn open_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        let rows = search.results.rows();
        let row = rows.iter().find(|row| Some(row.key()) == search.selected).or_else(|| rows.iter().find(|row| row.is_walked()));
        match row.copied() {
            Some(Row::Hit(_, hit)) => {
                let (opens, title) = (hit.opens.clone(), hit.title.clone());
                self.press_result(opens, title, window, cx);
            }
            Some(Row::More(heading, _)) => self.show_more_results(heading, cx),
            _ => search.open_first = search.named == Asked::Waiting || search.said == Asked::Waiting,
        }
    }

    /// "Show more": the rest of a heading's rows, the highlight on the first of them.
    fn show_more_results(&mut self, heading: Heading, cx: &mut Context<Self>) {
        let Some(search) = &mut self.quick_search else { return };
        let shown = search.results.rows().iter().filter(|row| matches!(row, Row::Hit(each, _) if *each == heading)).count();
        search.results.open(heading);
        search.selected = search.results.rows().iter().filter(|row| row.heading() == heading).nth(shown).map(Row::key);
        self.read_marks(cx);
        cx.notify();
    }

    /// Opens what a row stands for, unless it's gone or can't be reached now: then the search stays,
    /// and says so.
    fn press_result(&mut self, opens: Opens, title: String, window: &mut Window, cx: &mut Context<Self>) {
        let ask: Box<dyn FnOnce(&BoxClient) -> Way + Send> = match &opens {
            Opens::Area(_) | Opens::Setting(_) => return self.go_to_result(opens, title, Way::Clear, window, cx),
            Opens::InBots(key) => {
                let way = if self.in_bots_gone(key, cx) { Way::Gone } else { Way::Clear };
                return self.go_to_result(opens, title, way, window, cx);
            }
            Opens::Session(id) if self.is_listed(id) => {
                let way = self.session_away(id).map_or(Way::Clear, Way::Away);
                return self.go_to_result(opens, title, way, window, cx);
            }
            // What this window doesn't list, its box is asked about.
            Opens::Session(id) => {
                let id = id.clone();
                Box::new(move |client| match client.find_named("", std::slice::from_ref(&id)) {
                    Ok(Some(named)) if !named.places.as_ref().is_some_and(|places| places.sessions.iter().any(|row| row.id == id)) => Way::Gone,
                    _ => match client.where_is(&id) {
                        Ok(Location::Peer { on }) if !on.opens() => Way::Away(on.name),
                        _ => Way::Clear,
                    },
                })
            }
            Opens::Item(id) => {
                let id = id.clone();
                Box::new(move |client| match client.find_named("", std::slice::from_ref(&id)) {
                    Ok(Some(named)) if !named.places.as_ref().is_some_and(|places| places.items.iter().any(|item| item.id == id)) => Way::Gone,
                    _ => Way::Clear,
                })
            }
        };
        let client = self.client.clone();
        if !self.live {
            return self.go_to_result(opens, title, ask(&client), window, cx);
        }
        let way = cx.background_executor().spawn(async move { ask(&client) });
        let opening = cx.spawn_in(window, async move |this, cx| {
            let way = way.await;
            this.update_in(cx, |this, window, cx| this.go_to_result(opens, title, way, window, cx)).ok();
        });
        if let Some(search) = &mut self.quick_search {
            search.opening = Some(opening);
        }
    }

    fn in_bots_gone(&self, key: &str, cx: &App) -> bool {
        let Some(view) = self.area_view(Area::Bots).map(|view| view.read(cx)) else { return true };
        match key.split_once(':') {
            Some(("bot" | "elsewhere", bot)) => self.bot_gone(bot, cx),
            Some(("group", id)) => view.groups().is_some_and(|groups| groups.read(cx).gone(id)) || view.still_there(key) == Some(false),
            _ => {
                let list = view.group_chats().and_then(|chats| chats.read(cx).list.as_ref());
                list.is_some_and(|list| !list.group_chats.iter().any(|chat| group_chats::key(&chat.group_chat) == key))
            }
        }
    }

    fn go_to_result(&mut self, opens: Opens, title: String, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let problem = match way {
            Way::Clear => None,
            Way::Gone => Some(format!("“{title}” isn’t there anymore.")),
            Way::Away(computer) => Some(format!("{computer} isn’t answering. “{title}” opens once it does.")),
        };
        if let Some(problem) = problem {
            let gone = problem.ends_with("anymore.");
            let Some(search) = &mut self.quick_search else { return };
            if gone {
                search.results.remove(&opens);
                search.selected = None;
            }
            crate::accessibility::announce(&problem);
            search.problem = Some(problem);
            cx.notify();
            return;
        }
        let beside_bots = self.area == Area::Bots && self.compact_sidebar_visible(window.viewport_size().width, cx);
        self.close_quick_search(window, cx);
        match opens {
            Opens::InBots(key) => match (group_chats::reference(&key), key.strip_prefix("group:")) {
                (Some(chat), _) => self.open_group_chat(&chat, window, cx),
                (_, Some(group)) => self.open_group(group, window, cx),
                _ => {
                    let Some(view) = self.area_view(Area::Bots).cloned() else { return };
                    view.update(cx, |view, cx| view.select(Some(key), cx));
                    self.area_picked(&view, window, cx);
                    // (One with no conversation to open has its page.)
                    if self.area != Area::Bots {
                        self.show_area(Area::Bots, window, cx);
                    }
                }
            },
            Opens::Session(id) => {
                self.session_with_bot_strip = beside_bots;
                self.open_session_now(&id, window, cx);
            }
            Opens::Item(id) => self.open_queue_reference(&id, window, cx),
            Opens::Area(area) => self.show_area(area, window, cx),
            Opens::Setting(place) => self.show_setting(&place, window, cx),
        }
    }

    /// Says how it went to a screen reader, once for what's typed: its rows are said as the
    /// highlight reaches them.
    fn tell_search(&mut self, cx: &App) {
        let Some(search) = &self.quick_search else { return };
        if search.query.is_empty() || search.named == Asked::Waiting || search.said == Asked::Waiting {
            return;
        }
        let found: usize = search.results.0.iter().map(|section| section.found).sum();
        let words = match found {
            0 => self.nothing_found(search, cx).0,
            1 => "1 result".to_owned(),
            found => format!("{found} results"),
        };
        let words = std::iter::once(words).chain(self.search_notes(search, cx).into_iter().map(|note| note.words)).collect::<Vec<_>>().join(". ");
        if search.told.as_ref() != Some(&words) {
            crate::accessibility::announce(&words);
            if let Some(search) = &mut self.quick_search {
                search.told = Some(words);
            }
        }
    }

    /// Where this window's computer was last time, under where it's been since.
    fn read_been(&mut self, cx: &App) {
        if self.been_of == self.place_key {
            return;
        }
        self.been_of = self.place_key.clone();
        let kept = self.been_of.as_ref().and_then(|key| crate::yours::place(cx).been.remove(key)).unwrap_or_default();
        for key in kept {
            if !self.been.contains(&key) {
                self.been.push(key);
            }
        }
    }
}

/// What tests and shots hold back and let through, to see a search on its way.
#[cfg(feature = "stand-in")]
impl Workspace {
    /// Searches from now on wait for [`Self::answer_search`].
    pub fn hold_search(&mut self) {
        self.search_held = true;
    }

    /// Presses the row `key` names.
    pub fn press_search_result(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.quick_search {
            search.selected = Some(key.to_owned());
            self.open_highlighted(window, cx);
        }
    }

    /// The box's answer for what's typed now: its names, or what was said.
    pub fn answer_search(&mut self, conversations: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &self.quick_search else { return };
        let (query, client) = (search.query.clone(), self.client.clone());
        if conversations {
            self.take_said(client.search_setup(&query, SEARCH_MOST), window, cx);
        } else {
            let ids = if query.is_empty() { self.been_ids() } else { Vec::new() };
            self.take_named(client.find_named(&query, &ids), window, cx);
        }
    }
}
