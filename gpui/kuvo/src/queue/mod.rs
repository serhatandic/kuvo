//! The Work Queue area's main view: the queue (its items under the box's statuses, the whole queue
//! or a label's, narrowed by status chips, a search the box answers and removable filters), an item's page (what it
//! says, how far it is, its notes, files, links and the sessions working on it), and what you do:
//! add an item, change what one says, where it stands, its priority, labels, assignee and due day,
//! close it, delete it and bring it back, and make, change and remove labels. Everything on it is
//! the box's (`kuvo/work-queue?owner=all&counts=1`, with `q` for a search, `labels` and `statuses`;
//! `kuvo/work-queue/items/<id>`): its statuses, priorities and labels, its order, its counts, and
//! what may be done to each item (`can`). Every change goes to the box's route and what it answers
//! is what's drawn after, or why not, in its words. The app decides nothing but what it draws: a
//! search, the filters, the statuses picked and a label's list are sent to the box, which narrows
//! its view by them and counts it.
//!
//! Drawn as Bots' and Settings' pages are: the page's rows worked out once each time what they're
//! drawn from changes, then a virtual list that lays out only what's on screen.

pub(crate) mod attachments;
mod editor;
mod item_page;
pub use item_page::Entry;
pub mod marks;
mod references;
mod relations;
mod page;
mod picker;
pub(crate) mod preview;
#[cfg(feature = "shots")]
pub use preview::{ShotHoverPoint, ShotHoverTarget};
pub mod chat_references;

use std::collections::HashMap;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ListAlignment, ListState, Pixels, ScrollHandle, Size, Subscription, Task, px};
use kuvo_box::BoxClient;
use kuvo_box::accounts::said;
use kuvo_box::work_queue::{Item, ItemChange, Label, Narrow, NewItem, QueueSaid, Whole};
use kuvo_ui::{TextField, TextFieldEvent};

pub use picker::{Field, Picker, Target};

use crate::areas::Reading;
use crate::time;

pub(crate) fn bind_keys(cx: &mut App) {
    editor::bind_keys(cx);
    item_page::bind_keys(cx);
}

/// The fold's key for what's deleted.
pub const DELETED: &str = "deleted";

/// The least time between two reads of an open item for its ages, however many change (ms).
const AGES_APART: f64 = 15_000.;

/// A wait for an age to change looks at the clock this often (ms): a timer stands still while the
/// computer sleeps.
const CLOCK_LOOK: f64 = 60_000.;

/// The priority no mark is drawn for on a row: the one an item has when none was ever set.
pub const NORMAL: &str = "normal";

/// Where in the queue the list is: a place in the sidebar. (Which statuses it shows is a filter
/// over it, the chips, and goes with any place.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    /// The items wearing one label, by its id.
    Label(String),
    /// The items wearing none (the box's `labels=none`).
    NoLabel,
}

/// The list of the items without a label, by its key.
pub const NO_LABEL_KEY: &str = "no-label";

impl Scope {
    /// Its key, as [`QueueEvent::Select`] names it.
    pub fn key(&self) -> Option<String> {
        match self {
            Scope::All => None,
            Scope::Label(id) => Some(format!("label:{id}")),
            Scope::NoLabel => Some(NO_LABEL_KEY.into()),
        }
    }
}

/// What the main view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    List(Scope),
    /// An item's page, by its id.
    Item(String),
}

/// A filter over the list, shown as a chip to take off. The box applies it (`sources`, `owners` on
/// the view's route): the app only says which are on. (Every computer's items are in the one list:
/// a row names its computer where that helps, and no filter narrows to one.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Items from an outside source, by its kind.
    Source(String),
    /// One owner's items: yours, a bot's or a coding agent's, by the id the box gives it.
    Owner { owner: String, name: String },
}

impl Filter {
    pub fn words(&self) -> String {
        match self {
            Filter::Source(kind) => source_name(kind),
            Filter::Owner { name, .. } => format!("Owner: {name}"),
        }
    }

    /// Whether it's the same filter as `other`, whatever its computer or owner is called now.
    pub fn same(&self, other: &Filter) -> bool {
        match (self, other) {
            (Filter::Source(kind), Filter::Source(other)) => kind == other,
            (Filter::Owner { owner, .. }, Filter::Owner { owner: other, .. }) => owner == other,
            _ => false,
        }
    }
}

/// What the view asks of the window around it.
#[derive(Clone, Debug, PartialEq)]
pub enum QueueEvent {
    /// Open one of the sessions working on an item.
    Session(String),
    /// Show this list or item (none: the whole queue).
    Select(Option<String>),
    /// The queue changed: the box's view is to be read again.
    Changed,
    /// The view couldn't be read: Try Again, read it again.
    ReadAgain,
}

/// What a control asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open(String),
    Back,
    Session(String),
    Link(String),
    Fold(String),
    /// Folds a parent's sub-items under it in the list, or opens them again.
    FoldSubItems(String),
    AddFilter(Filter),
    RemoveFilter(usize),
    /// Lists the items wearing one label, or none (the whole queue: any).
    List(Scope),
    /// Takes off the statuses picked, the filters and the label (the search stays).
    ClearFilters,
    ClearSearch,
    /// A status chip turned on or off; with none on, the list shows what's open (the Open chip).
    PickStatus(String),
    /// The Open chip: no status picked.
    OpenOnly,
    /// Lists what's deleted under the whole queue, or stops.
    ShowDeleted(bool),
    /// Sessions work from the queue's items and keep their status, on all your computers, or don't.
    AgentsUseIt(bool),
    /// Change an item: where it stands, its priority, labels, assignee or due day.
    Set { item: String, change: Box<ItemChange> },
    Delete(String),
    Restore(String),
    New,
    /// New Item in a status, from that lane's band.
    NewIn(String),
    /// The keyboard to the search line (⌘F), or back to the list (Escape on an empty one).
    Search(bool),
    ToggleEditorSize,
    /// Open the menu of a chip (or close it, open already).
    Pick { target: Target, field: Field },
    ClosePicker,
    /// Whether New Item stays open after an item is made.
    CreateMore(bool),
    NewLabel,
    EditLabel(String),
    /// Ask before removing a label.
    RemoveLabel(String),
    /// The colour picked in a label's sheet (none: the box's choice).
    LabelColor(Option<String>),
    /// One of the item's notes, by its id, written again in its place.
    EditNote(String),
    /// Ask before deleting one of the item's notes, by its id.
    DeleteNote(String),
    /// Asks before an empty list is started where the saved one is gone.
    StartEmpty,
    /// Write a reply to one of the item's comments, by when it was written (as a reply names it).
    Reply(String),
}

/// A sheet over the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sheet {
    New,
    NewLabel,
    EditLabel(String),
    /// Removing a label, asked first.
    RemoveLabel(String),
    /// Deleting one of an item's notes (the item, the note's id), asked first.
    DeleteNote { item: String, note: String },
    /// Starting an empty list where the saved one is gone, asked first.
    StartEmpty,
}

/// What a new item is to be, beside what it says: each as picked from what the box offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub status: Option<String>,
    pub priority: Option<String>,
    pub labels: Vec<String>,
    /// A kind (`bot`, `agent`) and an id.
    pub assignee: Option<(String, String)>,
    pub due: Option<String>,
}

/// One of the page list's rows.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// A status's header (or Deleted's): its name, the box's count where it says one (Deleted's
    /// only: the status chips count the statuses), and whether it's folded.
    /// `add`: a new item may be added in it, from its band.
    Group { key: String, name: String, count: Option<usize>, folded: bool, add: bool },
    /// `depth`: how far under its parent it sits (0: under none). `subs`: whether its sub-items
    /// listed under it are folded, where it has any.
    Item { item: Box<Item>, depth: u8, deleted: bool, busy: bool, subs: Option<bool> },
    /// Nothing to list, in a line.
    Empty(String),
    Note { key: String, words: String, busy: bool },
    /// What couldn't be read, and why: [`kuvo_ui::CouldntLoad`], in a page's line.
    Failed { key: String, words: String, why: String },
    /// The saved list is gone from the only computer there is: an empty one can be started.
    Missing,
    /// The end of what a group lists so far, with more to come: drawn, it asks for them.
    More { key: String },
    End,
}

/// Whether an empty list can be started in place of one that couldn't be read, as the box says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartsEmpty {
    No,
    Asking,
    Yes,
}

/// The rows drawn under another here, as the box placed them (`under`), by the row each is under:
/// one whose row isn't drawn here (one status's chip lists that status alone) is at the top.
struct Nests<'a> {
    under: std::collections::HashSet<&'a str>,
    children: HashMap<&'a str, Vec<&'a Item>>,
}

impl<'a> Nests<'a> {
    fn of(items: &'a [Item], drawn: impl Fn(&Item) -> bool) -> Self {
        let here: std::collections::HashSet<&str> = items.iter().filter(|item| drawn(item)).map(|item| item.id.as_str()).collect();
        let mut nests = Nests { under: Default::default(), children: HashMap::new() };
        for item in items.iter().filter(|item| drawn(item)) {
            if let Some(under) = item.under.as_deref().filter(|under| here.contains(under)) {
                nests.under.insert(item.id.as_str());
                nests.children.entry(under).or_default().push(item);
            }
        }
        nests
    }

    fn under_parent(&self, item: &Item) -> bool {
        self.under.contains(item.id.as_str())
    }

    fn children(&self, id: &str) -> &[&'a Item] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }
}

/// What the app's own lists say of whom an item names (the workspace's, handed in): nothing is asked
/// of a computer for a face.
pub(crate) struct Known {
    /// Whose a session is (none: in none of the lists).
    pub session: std::rc::Rc<dyn Fn(&str, &App) -> Option<marks::SessionOf>>,
    /// A bot's look and how it is now, by its id, on whichever computer it lives.
    pub bot: std::rc::Rc<dyn Fn(&str, &App) -> Option<(Option<kuvo_box::areas::Look>, kuvo_ui::bot::State)>>,
}

/// The Work Queue area's main view.
pub struct QueueView {
    client: BoxClient,
    live: bool,
    said: Reading<QueueSaid>,
    /// Asked for a list that couldn't be read.
    starts_empty: StartsEmpty,
    shown: Shown,
    /// The list last shown: where Back from an item goes.
    scope: Scope,
    /// The item shown, whole.
    whole: Reading<Whole>,
    search: Entity<TextField>,
    /// What's searched for, as typed (the box searches; nothing is matched here).
    query: String,
    /// The box's view narrowed by the search, as it last answered one, and the words it answered
    /// for: drawn only while they're what's searched for.
    found: Reading<QueueSaid>,
    found_for: String,
    /// The route of that view's first page: what it's narrowed by, however far down it was read.
    found_first: String,
    /// The narrowed view being asked for now (its route): one at a time.
    narrow_flying: Option<String>,
    /// Asked for again while one was on its way: asked when it answers.
    narrow_again: bool,
    /// How far down each group it's been scrolled, past the box's first page (by status id, or
    /// `removed`), and the view that's for (what narrows it, its first page's route).
    further: std::collections::BTreeMap<String, usize>,
    further_for: String,
    /// How far down the list was as an item was opened from it: the row at its top, that row's place
    /// and how much of it was past the top.
    left_at: Option<(Row, gpui::ListOffset)>,
    /// Back from that item: the list goes there once its rows are drawn.
    returns: bool,
    /// The group whose next page is on its way.
    further_asked: Option<String>,
    /// Changes to an item sent and not answered yet, and the latest wanted while one is on its
    /// way (sent when it answers), by the item's id.
    flying: HashMap<String, ItemChange>,
    waiting: HashMap<String, ItemChange>,
    /// The field of the item being written that last had the keyboard.
    text_focus: Option<FocusHandle>,
    filters: Vec<Filter>,
    /// The statuses picked as chips, by id, in the box's order (none: what's open).
    statuses: Vec<String>,
    /// The pill row's scroll, and the pills that were on when it last brought one into view (so a
    /// change of them, from anywhere, scrolls to the first on, once).
    chips_scroll: ScrollHandle,
    chips_scrolled_for: std::cell::RefCell<Vec<String>>,
    /// What's deleted is listed under the whole queue (from the ⋯ menu).
    show_deleted: bool,
    /// Whether sessions work from it (none: not read yet, or it couldn't be).
    agents_use_it: Option<bool>,
    /// Groups folded or unfolded by hand, by their key (a status's id, or Deleted).
    folds: HashMap<String, bool>,
    /// Parents whose sub-items are folded under them, by hand (open unless folded).
    folded_parents: std::collections::HashSet<String>,
    /// Items with a change on its way.
    busy: std::collections::HashSet<String>,
    /// What the box last refused, over the page until closed.
    problem: Option<String>,
    sheet: Option<Sheet>,
    saving: bool,
    /// New Item goes as soon as the files being added to it are there.
    sheet_waits: bool,
    /// Comments and replies on their way, or waiting for their files, each with the item it's on
    /// (whichever is shown by then).
    comments: Vec<item_page::Sending>,
    sheet_error: Option<String>,
    /// Which opening of a sheet this is: an answer is its own opening's, never a later one's.
    sheet_opened: u64,
    /// The sheets' fields, made once: New Item's title and description, a label's name. (An item's
    /// page has fields of its own, `pages`.)
    title: Entity<TextField>,
    body: Entity<TextField>,
    body_composer: Entity<crate::composer::Composer>,
    picture_reads: HashMap<String, crate::pictures::Read>,
    enlarged: bool,
    draft_mentions: (String, Vec<kuvo_box::work_queue::Mention>),
    suggestion_at: usize,
    suggestions_dismissed: bool,
    return_to_draft: Option<(Shown, Reading<Whole>)>,
    relation_picker: Option<relations::Picker>,
    /// An item's page: where it walks, and what's being written on it.
    page: item_page::Page,
    /// Each item's title and description on its page, by its id: the shown item's, and any other
    /// whose words aren't saved yet.
    pages: HashMap<String, item_page::ItemWords>,
    page_scroll: ScrollHandle,
    name: Entity<TextField>,
    /// What New Item's chips say.
    draft: Draft,
    /// New Item stays open after an item is made, its text cleared.
    create_more: bool,
    /// What New Item last made, said at its foot while it stays open.
    created: Option<String>,
    /// The colour picked in a label's sheet (none: the box's choice).
    label_color: Option<String>,
    /// The menu open under a chip.
    picker: Option<Picker>,
    /// Its line: what narrows it, a label to make, a day to type.
    picker_field: Entity<TextField>,
    picker_focus: FocusHandle,
    picker_scroll: ScrollHandle,
    /// The window's size, as last drawn.
    viewport: Size<Pixels>,
    /// How wide the page is beside the window's column: a narrow one shows less on a row.
    room: Option<Pixels>,
    /// How wide the widest number in the list is drawn: its column, so each number sits right by
    /// its status (as last drawn).
    number_width: f32,
    /// A row drawn as though the pointer were on it (shots).
    #[cfg(feature = "shots")]
    hovered_for_shot: Option<String>,
    wants_focus: Option<FocusHandle>,
    sheet_focus: FocusHandle,
    this_box: String,
    known: Option<Known>,
    /// The clock an open item's next read is timed by (tests); the app's own otherwise. Ages are
    /// drawn in the box's words, never counted from it.
    now: Option<f64>,
    rows: Vec<Row>,
    list: ListState,
    focus: FocusHandle,
    tasks: HashMap<String, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<QueueEvent> for QueueView {}

impl Focusable for QueueView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl QueueView {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> QueueView {
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search items"));
        // (A long title wraps, on an item's page above all; Return still goes on to the description.)
        let title = cx.new(|cx| TextField::new(cx).bare().title().multi_line(1, 4).submits_on_enter(true).placeholder("Item title"));
        let body_composer = cx.new(|cx| crate::composer::Composer::item(client.clone(), cx));
        let body = body_composer.read(cx).field().clone();
        let name = cx.new(|cx| TextField::new(cx).placeholder("Name"));
        let picker_field = cx.new(|cx| TextField::new(cx).in_frame());
        let subscriptions = vec![
            cx.observe(&body_composer, |this: &mut QueueView, composer, cx| {
                // (Create was pressed while a file was still being added.)
                if this.sheet_waits && !composer.read(cx).waiting_for_item_files() {
                    this.sheet_waits = false;
                    match composer.update(cx, |composer, _| composer.take_item_files_failed()) {
                        Some(why) => composer.update(cx, |composer, cx| composer.say_unsent(format!("{why} The item wasn’t created. Add the picture again, or create the item without it."), cx)),
                        None => this.save_sheet(cx),
                    }
                }
                cx.notify();
            }),
            cx.subscribe(&search, |this: &mut QueueView, field, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => {
                    let query = field.read(cx).text().trim().to_owned();
                    if this.query != query {
                        this.query = query;
                        this.list.scroll_to(gpui::ListOffset::default());
                        this.search(cx);
                        this.rebuild(cx);
                    }
                }
                // Escape clears it; once clear, it closes.
                TextFieldEvent::Cancel if field.read(cx).text().is_empty() => this.act(Act::Search(false), cx),
                TextFieldEvent::Cancel => field.update(cx, |field, cx| field.set_text("", cx)),
                TextFieldEvent::Submit(_) => {}
            }),
            cx.subscribe(&title, |this: &mut QueueView, _, event: &TextFieldEvent, cx| match event {
                // Return in the title goes on to the description, as in a composer; ⌘↩ saves.
                TextFieldEvent::Submit(_) => {
                    this.wants_focus = Some(this.body.focus_handle(cx));
                    cx.notify();
                }
                TextFieldEvent::Cancel => this.close_sheet(cx),
                TextFieldEvent::Changed => {}
            }),
            cx.subscribe(&name, |this: &mut QueueView, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Submit(_) => this.save_sheet(cx),
                TextFieldEvent::Cancel => this.close_sheet(cx),
                TextFieldEvent::Changed => {}
            }),
            cx.subscribe(&body, |this: &mut QueueView, _, event: &TextFieldEvent, cx| {
                match event {
                    TextFieldEvent::Cancel => this.close_sheet(cx),
                    TextFieldEvent::Changed => this.refresh_draft_mentions(&this.body.clone(), cx),
                    _ => {}
                }
            }),
            cx.subscribe(&picker_field, |this: &mut QueueView, _, event: &TextFieldEvent, cx| this.picker_typed(event, cx)),
        ];
        let mut view = QueueView {
            client,
            live,
            said: Reading::NotYet,
            starts_empty: StartsEmpty::No,
            shown: Shown::List(Scope::All),
            scope: Scope::All,
            whole: Reading::NotYet,
            search,
            query: String::new(),
            found: Reading::NotYet,
            found_for: String::new(),
            found_first: String::new(),
            narrow_flying: None,
            narrow_again: false,
            further: Default::default(),
            further_for: String::new(),
            further_asked: None,
            left_at: None,
            returns: false,
            flying: HashMap::new(),
            waiting: HashMap::new(),
            text_focus: None,
            filters: Vec::new(),
            statuses: Vec::new(),
            chips_scroll: ScrollHandle::new(),
            chips_scrolled_for: std::cell::RefCell::new(Vec::new()),
            show_deleted: false,
            agents_use_it: None,
            folds: HashMap::new(),
            folded_parents: std::collections::HashSet::new(),
            busy: Default::default(),
            problem: None,
            sheet: None,
            saving: false,
            sheet_waits: false,
            comments: Vec::new(),
            sheet_error: None,
            sheet_opened: 0,
            title,
            body,
            body_composer,
            picture_reads: HashMap::new(),
            enlarged: false,
            draft_mentions: Default::default(),
            suggestion_at: 0,
            suggestions_dismissed: false,
            return_to_draft: None,
            relation_picker: None,
            page: item_page::Page::default(),
            pages: HashMap::new(),
            page_scroll: ScrollHandle::new(),
            name,
            draft: Draft::default(),
            create_more: false,
            created: None,
            label_color: None,
            picker: None,
            picker_field,
            picker_focus: cx.focus_handle(),
            picker_scroll: ScrollHandle::new(),
            viewport: Size::default(),
            room: None,
            number_width: 0.,
            #[cfg(feature = "shots")]
            hovered_for_shot: None,
            wants_focus: None,
            sheet_focus: cx.focus_handle(),
            this_box: crate::launch::HERE.into(),
            known: None,
            now: None,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            focus: cx.focus_handle(),
            tasks: HashMap::new(),
            _subscriptions: subscriptions,
        };
        view.rebuild(cx);
        let sized = kuvo_ui::theme::remeasure_on_text_size(&view.list, cx);
        view._subscriptions.push(sized);
        view
    }

    pub(crate) fn set_known(&mut self, known: Known) {
        self.known = Some(known);
    }

    fn session_of(&self, session: &str, cx: &App) -> Option<marks::SessionOf> {
        self.known.as_ref().and_then(|known| (known.session)(session, cx))
    }

    /// The look of a bot the box asked gave none for: one on another of your computers.
    fn bot_look(&self, id: &str, cx: &App) -> Option<kuvo_box::areas::Look> {
        self.known.as_ref().and_then(|known| (known.bot)(id, cx))?.0
    }

    /// Whom a menu's row names: a bot as its row in the sidebar has it now, with `look` where no list
    /// has one; else a coding agent.
    fn who(&self, kind: &str, id: &str, name: &str, look: Option<&kuvo_box::areas::Look>, cx: &App) -> marks::Who {
        let seen = (kind == "bot").then(|| self.known.as_ref().and_then(|known| (known.bot)(id, cx))).flatten();
        let (listed, state) = seen.unwrap_or((None, kuvo_ui::bot::State::Idle));
        marks::Who { id: id.to_owned(), name: name.to_owned(), look: listed.or_else(|| look.cloned()), state }
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    pub fn sheet(&self) -> Option<&Sheet> {
        self.sheet.as_ref()
    }

    pub fn filters(&self) -> &[Filter] {
        &self.filters
    }

    /// The statuses picked as chips (none: what's open).
    pub fn statuses(&self) -> &[String] {
        &self.statuses
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    /// The description composer being written in now, with its files: the shown item's page's, or
    /// New Item's.
    pub fn item_composer(&self) -> &Entity<crate::composer::Composer> {
        self.page_words().map_or(&self.body_composer, |words| &words.composer)
    }

    /// The fields an item is written in now, its title and its description: the shown item's
    /// page's, or New Item's while its sheet is up.
    pub fn item_fields(&self) -> (&Entity<TextField>, &Entity<TextField>) {
        self.page_words().map_or((&self.title, &self.body), |words| (&words.title, &words.body))
    }

    /// The field a label is named in.
    pub fn name_field(&self) -> &Entity<TextField> {
        &self.name
    }

    /// What New Item's chips say.
    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    /// The menu open under a chip, and its line.
    pub fn picker(&self) -> Option<&Picker> {
        self.picker.as_ref()
    }

    pub fn picker_field(&self) -> &Entity<TextField> {
        &self.picker_field
    }

    /// What's searched for, as it was typed.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The item shown, whole, once the box has said it.
    pub fn whole(&self) -> Option<&Whole> {
        match (&self.whole, &self.shown) {
            (Reading::Ready(whole), Shown::Item(id)) if &whole.item.id == id => Some(whole),
            _ => None,
        }
    }

    /// The clock an open item's next read is timed by (tests).
    pub fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    fn now(&self) -> f64 {
        self.now.unwrap_or_else(time::now_ms)
    }

    pub fn set_this_box(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.this_box != name {
            self.this_box = name.to_owned();
            self.rebuild(cx);
        }
    }

    /// The day `offset` days from today, as the box writes a day. Today is the box's (`today` on
    /// its view), never this computer's clock; nothing where the box hasn't said it.
    fn today(&self, offset: i64) -> String {
        self.queue().and_then(|said| time::day_after(&said.today, offset)).unwrap_or_default()
    }

    /// The box's view, as the sidebar read it.
    pub fn set_said(&mut self, mut said: Reading<QueueSaid>, cx: &mut Context<Self>) {
        // (The item shown, read whole since, is newer than a view read before that: kept, so no
        // lane lags its page.)
        if let (Reading::Ready(list), Some(whole)) = (&mut said, self.whole()) {
            adopt(list, &whole.item);
        }
        let changed = self.said != said;
        if changed { self.said = said; }
        self.ask_whether_it_starts_empty(changed, cx);
        if changed {
            // (The queue changed: a narrowed list, which is the box's answer to another ask, is
            // asked for again, or it would show what was until you changed something.)
            if !self.narrowing().is_empty() {
                self.search(cx);
            }
            if let Some(whole) = self.whole()
                && let Some(listed) = self.queue().and_then(|list| list.items.iter().find(|each| each.id == whole.item.id))
            {
                // The list can announce another writer's change before the next page read.
                // An editor already in use keeps the version its words were written over.
                if listed.updated.at > whole.item.updated.at && !self.being_written() {
                    self.read(cx);
                } else if whole.words_change_at.is_none() && listed.updated.at == whole.item.updated.at && listed.updated.at_words != whole.item.updated.at_words {
                    // COMPAT(2027-03-11): older computers word ages anew on the list alone.
                    self.read_ages(cx);
                }
            }
            self.rebuild(cx);
        }
    }

    /// A list that couldn't be read may be gone for good: the box says whether an empty one can be
    /// started (an older one has no such route, which is a no). Until it has, it's still loading,
    /// so nothing is offered or ruled out too early. Read again to the same failure, what was offered stays until the answer.
    fn ask_whether_it_starts_empty(&mut self, changed: bool, cx: &mut Context<Self>) {
        if !matches!(self.said, Reading::Failed(_)) {
            self.tasks.remove("starts-empty");
            self.starts_empty = StartsEmpty::No;
            // (The list is back: there's nothing left to ask.)
            if self.sheet == Some(Sheet::StartEmpty) && !self.saving && self.said.ready().is_some() { self.close_sheet(cx); }
            return;
        }
        if changed { self.starts_empty = StartsEmpty::Asking; }
        self.run("starts-empty", BoxClient::work_queue_can_start_empty, |this, can, _| {
            this.starts_empty = if can { StartsEmpty::Yes } else { StartsEmpty::No };
        }, cx);
    }

    /// The box's whole view.
    fn queue(&self) -> Option<&QueueSaid> {
        match &self.said {
            Reading::Ready(said) => Some(said),
            _ => None,
        }
    }

    /// What narrows the list now, for the box to apply: what's searched for, the filters that are
    /// on, the statuses picked (Deleted with them, where it's listed), and the label whose list
    /// shows, or waits under the item opened from it. (Open, with no status picked, isn't sent: its
    /// lanes are the whole view's.)
    pub fn narrowing(&self) -> Narrow {
        let mut by = Narrow { q: self.query.clone(), ..Narrow::default() };
        for filter in &self.filters {
            match filter {
                Filter::Source(kind) => by.sources.push(kind.clone()),
                Filter::Owner { owner, .. } => by.owners.push(owner.clone()),
            }
        }
        match &self.scope {
            Scope::Label(id) => by.labels.push(id.clone()),
            Scope::NoLabel => by.labels.push("none".into()),
            Scope::All => {}
        }
        if !self.statuses.is_empty() {
            by.statuses = self.statuses.clone();
            if self.lists_deleted() {
                by.statuses.push("removed".into());
            }
        }
        // (Scrolled down a group of this same view: further down it.)
        if self.further_for == by.first_page() {
            by.more = self.further.clone();
        }
        by
    }

    /// What the list is drawn from: the box's view, or, while anything narrows it, the view the
    /// box narrowed by exactly that. Further down a group is the same view: what's listed stays
    /// while the rest comes.
    fn view(&self) -> Option<&QueueSaid> {
        let by = self.narrowing();
        if by.is_empty() {
            return self.queue();
        }
        match &self.found {
            Reading::Ready(found) if self.found_for == by.route() => Some(found),
            Reading::Ready(found) if self.found_first == by.first_page() => Some(found),
            _ if !by.filters() => self.queue(),
            _ => None,
        }
    }

    /// Whether the box is yet to answer for what narrows the list now, with nothing to draw till then.
    pub fn searching(&self) -> bool {
        let by = self.narrowing();
        !by.is_empty() && self.view().is_none() && self.found_for != by.route()
    }

    /// Whether group `key`, listing `listed`, has more to list: said by the box, and either on its
    /// way or yet to be asked for (one that brought fewer than asked can't be read further now).
    fn lists_further(&self, said: &QueueSaid, key: &str, listed: usize) -> bool {
        let asked = self.narrowing().more.get(key).copied().unwrap_or(0).max(kuvo_box::work_queue::PAGE);
        said.more.get(key).is_some_and(|more| *more > 0) && (listed >= asked || self.further_asked.as_deref() == Some(key))
    }

    /// Lists group `key` (a status's id, or `removed`) a page further down, once what it lists
    /// now reaches as far as was asked: drawn as its end comes into view.
    fn further_down(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(said) = self.view() else { return };
        let listed = if key == "removed" { said.removed.len() } else { said.items.iter().filter(|item| item.status == key).count() };
        let asked = self.narrowing().more.get(key).copied().unwrap_or(0).max(kuvo_box::work_queue::PAGE);
        // (Fewer than asked for, with more said: they can't be read now. Not asked for again.)
        if listed < asked || said.more.get(key).copied().unwrap_or(0) == 0 {
            return;
        }
        let first = self.narrowing().first_page();
        if self.further_for != first {
            self.further.clear();
            self.further_for = first;
        }
        self.further.insert(key.to_owned(), listed + kuvo_box::work_queue::PAGE);
        self.further_asked = Some(key.to_owned());
        self.search(cx);
    }

    /// Asks the box for the view narrowed by what's typed and the filters on. One at a time: what
    /// narrows it when an answer comes is asked next (so words typed quickly are a request for the
    /// first and one for the last, not one a letter), and an answer is only ever taken for what
    /// narrows the list now.
    pub(crate) fn search(&mut self, cx: &mut Context<Self>) {
        let by = self.narrowing();
        if by.is_empty() {
            self.found = Reading::NotYet;
            self.found_for.clear();
            self.found_first.clear();
            return;
        }
        let route = by.route();
        // (One's on its way: this is asked when it answers.)
        if self.narrow_flying.is_some() {
            self.narrow_again = true;
            return;
        }
        self.narrow_flying = Some(route.clone());
        self.narrow_again = false;
        self.run(
            "search",
            move |client| client.work_queue_narrowed(&by),
            move |this, read, cx| {
                this.narrow_flying = None;
                this.further_asked = None;
                // Still what narrows the list: taken. Narrowed otherwise meanwhile: dropped.
                if this.narrowing().route() == route {
                    this.found_first = this.narrowing().first_page();
                    this.found_for = route;
                    this.found = match read {
                        Ok(found) => Reading::Ready(found),
                        Err(kuvo_box::Error::NeedsUpdating { .. }) => Reading::Ready(Default::default()),
                        Err(error) => Reading::Failed(error.to_string()),
                    };
                }
                // Asked for again meanwhile (other words, a filter, or a change to an item): now.
                if this.narrow_again {
                    this.search(cx);
                }
            },
            cx,
        );
    }

    /// Shows what `key` names (none: the whole queue).
    pub fn show(&mut self, key: Option<&str>, cx: &mut Context<Self>) {
        let shown = match key.map(|key| key.split_once(':').unwrap_or((key, ""))) {
            Some(("item", id)) => Shown::Item(id.to_owned()),
            Some(("label", id)) => Shown::List(Scope::Label(id.to_owned())),
            Some((NO_LABEL_KEY, _)) => Shown::List(Scope::NoLabel),
            _ => Shown::List(Scope::All),
        };
        if self.shown != shown {
            // (What's being written on the page it leaves is saved, for its own item.)
            self.leave_writing(cx);
            // An item is over the list it was opened from, which is as it was once it's back: as far
            // down, with the pages read. Any other list starts at its top, with its first page.
            let from_list = matches!(self.shown, Shown::List(_));
            match &shown {
                Shown::Item(_) if from_list => {
                    let top = self.list.logical_scroll_top();
                    self.left_at = self.rows.get(top.item_ix).map(|row| (row.clone(), top));
                }
                Shown::Item(_) => {}
                Shown::List(scope) => {
                    self.returns = !from_list && *scope == self.scope && self.left_at.is_some();
                    if !self.returns {
                        self.further.clear();
                    }
                    self.scope = scope.clone();
                }
            }
            let listed = matches!(shown, Shown::List(_));
            self.shown = shown;
            self.problem = None;
            self.sheet = None;
            self.return_to_draft = None;
            self.relation_picker = None;
            self.picture_reads.clear();
            self.picker = None;
            self.sheet_error = None;
            // (A change still on its way answers for its own item, not for what's shown now.)
            self.saving = false;
            self.whole = Reading::NotYet;
            self.list.scroll_to(gpui::ListOffset::default());
            self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.read(cx);
            // (A label's list is the box's too: its items, and its counts of them.)
            if listed {
                self.search(cx);
            }
        }
        self.rebuild(cx);
    }

    /// Where the page shown leads up to: an item's to the list it was opened from (the whole queue,
    /// or a label's), a label's list to the whole queue. None on the whole queue, and for an item
    /// looked at over a draft: its own bar leads back to that.
    fn leads_up(&self) -> Option<&Scope> {
        match &self.shown {
            _ if self.return_to_draft.is_some() => None,
            Shown::Item(_) => Some(&self.scope),
            Shown::List(Scope::All) => None,
            Shown::List(_) => Some(&Scope::All),
        }
    }

    /// That list's name, and whether it's the whole queue.
    pub fn up(&self) -> Option<(String, bool)> {
        self.leads_up().map(|scope| (self.scope_name(scope), *scope == Scope::All))
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.leads_up().cloned() {
            self.act(Act::List(scope), cx);
        }
    }

    /// The title of item `id`, once its page has read it.
    pub fn item_title(&self, id: &str) -> Option<String> {
        self.whole().filter(|whole| whole.item.id == id).map(|whole| whole.item.title.clone())
    }

    /// Reads the item shown, whole (again, each time it's shown). What's being written on its page
    /// keeps the item it's written over (`keeps_shown`).
    pub fn read(&mut self, cx: &mut Context<Self>) {
        self.read_shown(false, cx);
        self.run("agents-use-it", |client| client.work_queue_preferences(), |this, read, _| {
            if let Ok(now) = read {
                this.agents_use_it = Some(now.use_work_queue);
            }
        }, cx);
    }

    /// Reads it as it is now, also while something on its page is being written: the box answered a
    /// change made here, or refused one, and the page goes on from what's there now. The words being
    /// written stay in their fields.
    fn read_newest(&mut self, cx: &mut Context<Self>) {
        self.read_shown(true, cx);
    }

    fn read_shown(&mut self, newest: bool, cx: &mut Context<Self>) {
        let Shown::Item(item) = self.shown.clone() else { return };
        // (One asked before this answers with no more than this does; this never takes the place of a
        // read a change waits for.)
        self.tasks.remove("read-ages");
        if newest {
            self.tasks.remove("read-again");
        }
        let asked = item.clone();
        self.run(if newest { "read-item" } else { "read-again" }, move |client| client.work_item(&asked), move |this, read, cx| {
            if this.shown == Shown::Item(item) {
                if !newest && let Ok(value) = &read && this.keeps_shown(value) {
                    // (Its computer didn't bring the rest: asked again in a moment, as ever.)
                    this.read_rest(value.partial, cx);
                    return;
                }
                this.whole = match (read, &this.whole) {
                    (Ok(value), _) => {
                        this.read_whole(&value, cx);
                        Reading::Ready(value)
                    }
                    (Err(error), Reading::Ready(value)) => {
                        if !matches!(this.page.file_refresh, item_page::FileRefresh::Current) {
                            this.page.file_refresh = item_page::FileRefresh::Failed(said(&error));
                        }
                        Reading::Ready(value.clone())
                    }
                    (Err(kuvo_box::Error::NeedsUpdating { .. }), _) => {
                        this.scope = Scope::All;
                        this.shown = Shown::List(Scope::All);
                        return;
                    },
                    (Err(error), _) => Reading::Failed(error.to_string()),
                };
            }
        }, cx);
    }

    /// Reads the item shown again when the first of its ages changes, as the box says
    /// (`wordsChangeAt`). Asked for as its page is drawn, so one that's off screen isn't read.
    fn keep_ages(&mut self, cx: &mut Context<Self>) {
        if !self.live { return; }
        let due = self.whole().and_then(|whole| whole.words_change_at).map(|at| at.max(self.page.ages_read + AGES_APART));
        if self.page.ages_due == due { return; }
        self.page.ages_due = due;
        let Some(due) = due else {
            self.tasks.remove("ages");
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            loop {
                let Ok(left) = this.read_with(cx, |this, _| due - this.now()) else { return };
                if left <= 0. { break; }
                cx.background_executor().timer(std::time::Duration::from_millis(left.min(CLOCK_LOOK).ceil() as u64)).await;
            }
            this.update(cx, |this, cx| this.read_ages(cx)).ok();
        });
        self.tasks.insert("ages".into(), task);
    }

    /// Reads the item shown again for its ages. What's shown stays where the answer is older or
    /// brings less, or where something on its page is being written over it (`keeps_shown`).
    fn read_ages(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.whole().map(|whole| whole.item.id.clone()) else { return };
        self.page.ages_read = self.now();
        let asked = item.clone();
        self.run("read-ages", move |client| client.work_item(&asked), move |this, read, cx| {
            let (Ok(value), Some(shown)) = (read, this.whole().filter(|whole| whole.item.id == item)) else { return };
            if value.item.updated.at < shown.item.updated.at || brings_less(&value, shown) || this.keeps_shown(&value) { return; }
            this.read_whole(&value, cx);
            this.whole = Reading::Ready(value);
        }, cx);
    }

    /// Whether the item shown stays as it is over `read`, the same one read again: something on its
    /// page is being written, and it changed elsewhere or the read brings less of it.
    fn keeps_shown(&self, read: &Whole) -> bool {
        self.being_written() && self.whole().is_some_and(|shown| shown.item.id == read.item.id && (shown.item.updated.at != read.item.updated.at || brings_less(read, shown)))
    }

    /// An item read whole: what every list shows of it is this, at once (and the box's counts are
    /// read again); one whose computer answers but whose read didn't bring the rest is read again
    /// in a moment.
    fn read_whole(&mut self, whole: &Whole, cx: &mut Context<Self>) {
        if !whole.partial && !whole.told {
            self.page.file_refresh = item_page::FileRefresh::Current;
        }
        let mut moved = false;
        for said in [&mut self.said, &mut self.found] {
            if let Reading::Ready(said) = said {
                moved |= adopt(said, &whole.item);
            }
        }
        if moved {
            cx.emit(QueueEvent::Changed);
        }
        self.read_rest(whole.partial, cx);
    }

    /// Reads the item shown again in a moment where its computer didn't bring the rest (`partial`).
    fn read_rest(&mut self, partial: bool, cx: &mut Context<Self>) {
        if partial && self.live && self.page.rereads < 5 {
            self.page.rereads += 1;
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                this.update(cx, |this, cx| this.read(cx)).ok();
            });
            self.tasks.insert("reread-item".into(), task);
        }
    }

    /// Runs `work` against the box, in the app off this thread, in tests and shots at once, and
    /// hands what it came to to `then`. A newer one under the same name replaces an older.
    fn run<T: Send + 'static>(&mut self, name: impl Into<String>, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut QueueView, T, &mut Context<QueueView>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let name = name.into();
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                this.rebuild(cx);
            },
        );
        if let Some(task) = started.into_task() {
            self.tasks.insert(name, task);
        }
    }

    // MARK: What's shown

    fn status_name(&self, id: &str) -> Option<String> {
        self.queue()?.statuses.iter().find(|status| status.id == id).map(|status| status.name.clone())
    }

    fn lists_status(&self, id: &str) -> bool {
        self.queue().is_some_and(|said| said.statuses.iter().any(|status| status.id == id))
    }

    /// The statuses the box says an item is closed in (Done, Canceled), in its order, but `now`'s:
    /// what an item's Mark menu offers, the first as its page's finish button.
    fn closing(&self, now: &str) -> Vec<(String, String)> {
        self.queue().map(|said| said.statuses.iter().filter(|status| status.closed && status.id != now).map(|status| (status.id.clone(), status.name.clone())).collect()).unwrap_or_default()
    }

    fn priority_name(&self, id: &str) -> Option<String> {
        self.queue()?.priorities.iter().find(|priority| priority.id == id).map(|priority| priority.name.clone())
    }

    /// A label, as the box's view lists it.
    fn label(&self, id: &str) -> Option<&Label> {
        self.queue()?.labels.iter().find(|label| label.id == id)
    }

    /// The item shown: whole once read, else as the list has it.
    fn item(&self, id: &str) -> Option<&Item> {
        if let Some(whole) = self.whole() {
            return Some(&whole.item);
        }
        let said = self.queue()?;
        said.items.iter().chain(&said.removed).find(|item| item.id == id)
    }

    /// Whether item `id` is among the list's rows now (drawn or scrolled past).
    pub fn lists(&self, id: &str) -> bool {
        self.rows.iter().any(|row| matches!(row, Row::Item { item, .. } if item.id == id))
    }

    /// The box's view as it's drawn now (with what a change answered since it was read).
    pub fn said(&self) -> &Reading<QueueSaid> {
        &self.said
    }

    fn scope_name(&self, scope: &Scope) -> String {
        match scope {
            Scope::All => None,
            Scope::Label(id) => self.label(id).map(|label| label.name.clone()),
            Scope::NoLabel => Some("No Label".into()),
        }
        .unwrap_or_else(|| "Work Queue".into())
    }

    /// Draws item `id`'s row as though the pointer were on it (shots).
    #[cfg(feature = "shots")]
    pub fn hover_for_shot(&mut self, id: &str, cx: &mut Context<Self>) {
        self.hovered_for_shot = Some(id.to_owned());
        self.list.reset(self.rows.len());
        cx.notify();
    }

    /// Keep the unresolved state visible in offscreen loading-state captures.
    #[cfg(feature = "shots")]
    pub fn show_loading_for_shot(&mut self, cx: &mut Context<Self>) {
        self.said = Reading::NotYet;
        self.rebuild(cx);
    }

    /// Folded by hand. (What's closed is listed only once its chip is picked, so it starts open.)
    fn is_folded(&self, key: &str) -> bool {
        self.folds.get(key).copied().unwrap_or(false)
    }

    /// Whether the list is narrowed by the search, a filter or the statuses picked: nothing stays
    /// folded then.
    fn narrowed(&self) -> bool {
        !self.query.is_empty() || !self.filters.is_empty() || !self.statuses.is_empty()
    }

    /// Whether what's deleted is listed: asked for, under the whole queue.
    fn lists_deleted(&self) -> bool {
        self.show_deleted && self.scope == Scope::All
    }

    /// Whether the list shows status `id`'s items: picked, or open with none picked. (One the view
    /// doesn't list, kept as it came from a newer box, shows with none picked.)
    fn shows_status(&self, said: &QueueSaid, id: &str) -> bool {
        if !self.statuses.is_empty() {
            return self.statuses.iter().any(|picked| picked == id);
        }
        said.statuses.iter().find(|status| status.id == id).is_none_or(|status| !status.closed)
    }

    /// Works the page's rows out again, from what it's drawn from now.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let rows = match self.shown {
            Shown::List(_) => self.list_rows(),
            Shown::Item(_) => Vec::new(),
        };
        // Only the rows that changed are laid out again; the rest keep their places and the page
        // keeps its scroll.
        if rows != self.rows {
            let start = self.rows.iter().zip(&rows).take_while(|(old, new)| old == new).count();
            let tail = self.rows[start..].iter().rev().zip(rows[start..].iter().rev()).take_while(|(old, new)| old == new).count();
            self.list.splice(start..self.rows.len() - tail, rows.len() - tail - start);
            self.rows = rows;
        }
        if self.returns && matches!(self.shown, Shown::List(_)) && self.unread().is_none() {
            self.returns = false;
            if let Some((row, mut top)) = self.left_at.take() {
                // (Its place, should the list have changed over it meanwhile; else as far down.)
                top.item_ix = self.rows.iter().position(|each| *each == row).unwrap_or(top.item_ix);
                self.list.scroll_to(top);
            }
        }
        cx.notify();
    }

    fn unread(&self) -> Option<Vec<Row>> {
        match &self.said {
            // (The one loading line in the window, also while its computer starts: it's read again
            // by itself, so the box's "try again" isn't said.)
            Reading::Failed(_) if self.starts_empty == StartsEmpty::Yes => return Some(vec![Row::Missing, Row::End]),
            Reading::Failed(why) if self.starts_empty == StartsEmpty::No => return Some(vec![Row::Failed { key: "queue-failed".into(), words: "The Work Queue couldn’t be read".into(), why: why.clone() }, Row::End]),
            Reading::Failed(_) | Reading::NotYet => return Some(vec![Row::Note { key: "queue-loading".into(), words: "Loading the Work Queue…".into(), busy: true }, Row::End]),
            Reading::Ready(_) => {}
        }
        // (Further down a group, what's listed stays while the rest comes.)
        if self.narrowing().is_empty() || self.view().is_some() {
            return None;
        }
        // (What the box answered for other words or filters is never drawn under these.)
        if self.searching() {
            let words = if self.query.is_empty() { "Loading…".to_owned() } else { format!("Searching for “{}”…", self.query) };
            return Some(vec![Row::Note { key: "search-loading".into(), words, busy: true }, Row::End]);
        }
        match &self.found {
            Reading::NotYet => Some(vec![Row::Note { key: "search-loading".into(), words: format!("Searching for “{}”…", self.query), busy: true }, Row::End]),
            Reading::Failed(why) => Some(vec![Row::Failed { key: "search-failed".into(), words: "The search couldn’t be read".into(), why: why.clone() }, Row::End]),
            Reading::Ready(_) => None,
        }
    }

    fn list_rows(&self) -> Vec<Row> {
        if let Some(rows) = self.unread() {
            return rows;
        }
        let Some(said) = self.view() else { return Vec::new() };
        let narrowed = self.narrowed();
        // One status picked: its items alone, under no band (its chip says it). The bands carry no
        // counts: the chips over the list say them.
        let single = self.statuses.len() == 1;
        // A sub-item sits where the box placed it: under its parent (in a status of its own),
        // and not again in its own lane.
        // (With none picked, a closed sub-item isn't drawn under its open parent: the box lists a
        // closed lane a page at a time, and only its chip pages it. The parent's count says it.)
        let nests = Nests::of(&said.items, |item: &Item| self.shows_status(said, &item.status));
        let mut rows = Vec::new();
        for status in said.statuses.iter().filter(|status| self.shows_status(said, &status.id)) {
            let items: Vec<&Item> = said.items.iter().filter(|item| item.status == status.id && !nests.under_parent(item)).collect();
            // (What the lane has loaded is the box's page, its sub-items under parents elsewhere
            // too: whether it lists further goes by that. One whose loaded items all sit under
            // their parents still shows, for its next page.)
            let loaded = said.items.iter().filter(|item| item.status == status.id).count();
            let further = self.lists_further(said, &status.id, loaded);
            if items.is_empty() && !further {
                continue;
            }
            let folded = !single && !narrowed && self.is_folded(&status.id);
            if !single {
                rows.push(Row::Group { key: status.id.clone(), name: status.name.clone(), count: None, folded, add: true });
            }
            if !folded {
                rows.extend(self.nested(items, &nests));
                if further {
                    rows.push(Row::More { key: status.id.clone() });
                }
            }
        }
        // An item in a status the view doesn't list (kept as it came from a newer box) isn't hidden:
        // each such status is a group of its own, after the rest, under the name it came by.
        let mut unlisted: Vec<&str> = Vec::new();
        for item in said.items.iter().filter(|item| !said.statuses.iter().any(|status| status.id == item.status) && self.shows_status(said, &item.status) && !nests.under_parent(item)) {
            if !unlisted.contains(&item.status.as_str()) {
                unlisted.push(&item.status);
            }
        }
        for status in unlisted {
            let items: Vec<&Item> = said.items.iter().filter(|item| item.status == status && !nests.under_parent(item)).collect();
            let folded = !narrowed && self.is_folded(status);
            rows.push(Row::Group { key: status.to_owned(), name: status.to_owned(), count: None, folded, add: false });
            if !folded {
                rows.extend(self.nested(items, &nests));
            }
        }
        // What it says when it lists nothing, as the box says it for what narrowed it (#5622).
        if rows.is_empty() && let Some(words) = &said.empty {
            rows.push(Row::Empty(words.clone()));
        }
        // What's deleted, the box keeps a while: under the whole queue, when it's asked for.
        if self.lists_deleted() && !said.removed.is_empty() {
            let folded = self.is_folded(DELETED);
            rows.push(Row::Group { key: DELETED.into(), name: "Deleted".into(), count: Some(said.counts.removed), folded, add: false });
            if !folded {
                rows.extend(said.removed.iter().map(|item| Row::Item { item: Box::new(item.clone()), depth: 0, deleted: true, busy: self.busy.contains(&item.id), subs: None }));
                if self.lists_further(said, "removed", said.removed.len()) {
                    rows.push(Row::More { key: "removed".into() });
                }
            }
        }
        rows.push(Row::End);
        rows
    }

    /// A lane's items in the box's order, each with its sub-items right under it (theirs under
    /// them in turn), unless it's folded.
    fn nested(&self, items: Vec<&Item>, nests: &Nests) -> Vec<Row> {
        let mut rows = Vec::new();
        for item in items {
            self.nest(item, 0, nests, &mut rows);
        }
        rows
    }

    fn nest(&self, item: &Item, depth: u8, nests: &Nests, rows: &mut Vec<Row>) {
        let children = nests.children(&item.id);
        let folded = self.folded_parents.contains(&item.id);
        let subs = (!children.is_empty()).then_some(folded);
        rows.push(Row::Item { item: Box::new(item.clone()), depth, deleted: false, busy: self.busy.contains(&item.id), subs });
        if !folded {
            for child in children {
                self.nest(child, depth.saturating_add(1), nests, rows);
            }
        }
    }

    /// The filters the box's view offers: its computers (where another told of its queue), its
    /// outside sources, and its owners, each with whom it names (none: you, or a source).
    fn offered_filters(&self, cx: &App) -> Vec<(String, Vec<(Filter, Option<marks::Who>)>)> {
        let Some(said) = self.queue() else { return Vec::new() };
        let mut groups = Vec::new();
        let mut sources: Vec<&String> = said.counts.sources.keys().collect();
        sources.sort();
        if !sources.is_empty() {
            groups.push(("Source".to_owned(), sources.into_iter().map(|kind| (Filter::Source(kind.clone()), None)).collect()));
        }
        // (Each by the name the box gives it: your own list is "Your own".)
        let who = |kind: &str, id: &str, name: &str, look| (kind != "you").then(|| self.who(kind, id, name, look, cx));
        let owners: Vec<(Filter, Option<marks::Who>)> = match &said.owner_filters {
            Some(owners) => owners.iter().map(|owner| (Filter::Owner { owner: owner.id.clone(), name: owner.name.clone() }, who(&owner.kind, &owner.id, &owner.name, owner.look.as_ref()))).collect(),
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // (It lists every session that keeps an item among its owners, and a bot by its conversation.)
            None => said.owners.iter().filter(|owner| matches!(owner.kind.as_str(), "you" | "bot")).filter_map(|owner| {
                let (id, name) = (&owner.owner, owner.name()?);
                let bot = match self.session_of(id, cx) {
                    Some(marks::SessionOf::Bot { id, .. }) => id,
                    _ => id.clone(),
                };
                let who = who(&owner.kind, &bot, &name, None);
                Some((Filter::Owner { owner: id.clone(), name }, who))
            }).collect(),
        };
        if !owners.is_empty() {
            groups.push(("Owner".to_owned(), owners));
        }
        groups
    }

    // MARK: Changes

    /// Lists only what a bot is to do.
    pub(crate) fn show_bot(&mut self, bot: &str, name: &str, cx: &mut Context<Self>) {
        self.act(Act::ClearSearch, cx);
        self.act(Act::ClearFilters, cx);
        self.act(Act::AddFilter(Filter::Owner { owner: bot.to_owned(), name: name.to_owned() }), cx);
    }

    /// What a control asked for.
    pub fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        if self.client.gate().is_held() && matches!(act, Act::New | Act::NewLabel) {
            return;
        }
        match act {
            Act::Open(item) if self.return_to_draft.is_some() => self.open_reference(item, cx),
            Act::Open(item) => {
                // (Up and Down on its page walk the list it was opened from.)
                if matches!(self.shown, Shown::List(_)) {
                    self.page.walk = self.listed();
                }
                cx.emit(QueueEvent::Select(Some(format!("item:{item}"))))
            }
            Act::Back if self.return_to_draft.is_some() => {
                if let Some((shown, whole)) = self.return_to_draft.take() {
                    self.shown = shown;
                    self.whole = whole;
                    self.problem = None;
                    self.read_newest(cx);
                    self.list.scroll_to(gpui::ListOffset::default());
                    self.wants_focus = Some(self.body.focus_handle(cx));
                }
            }
            Act::Back => cx.emit(QueueEvent::Select(self.scope.key())),
            Act::Session(session) => cx.emit(QueueEvent::Session(session)),
            Act::Link(url) => {
                if kuvo_ui::markdown::opens(&url) {
                    kuvo_ui::links::open(&url, kuvo_ui::links::Place::WorkQueue, cx);
                }
            }
            Act::Fold(key) => {
                let folded = self.is_folded(&key);
                self.folds.insert(key, !folded);
            }
            Act::FoldSubItems(id) => {
                if !self.folded_parents.remove(&id) {
                    self.folded_parents.insert(id);
                }
            }
            Act::AddFilter(filter) => {
                if !self.filters.iter().any(|each| each.same(&filter)) {
                    self.filters.push(filter);
                    self.list.scroll_to(gpui::ListOffset::default());
                    self.search(cx);
                }
            }
            Act::RemoveFilter(ix) => {
                if ix < self.filters.len() {
                    self.filters.remove(ix);
                    self.search(cx);
                }
            }
            Act::List(scope) => cx.emit(QueueEvent::Select(scope.key())),
            Act::ClearFilters => {
                if self.shown != Shown::List(Scope::All) && matches!(self.shown, Shown::List(_)) {
                    cx.emit(QueueEvent::Select(None));
                }
                self.filters.clear();
                self.statuses.clear();
                self.list.scroll_to(gpui::ListOffset::default());
                self.search(cx);
            }
            Act::ClearSearch => self.search.update(cx, |field, cx| field.set_text("", cx)),
            Act::PickStatus(id) => {
                if let Some(at) = self.statuses.iter().position(|picked| picked == &id) {
                    self.statuses.remove(at);
                } else if self.lists_status(&id) {
                    self.statuses.push(id);
                    // (In the box's order, as the chips are.)
                    let order: Vec<String> = self.queue().map(|said| said.statuses.iter().map(|status| status.id.clone()).collect()).unwrap_or_default();
                    self.statuses.sort_by_key(|picked| order.iter().position(|each| each == picked));
                }
                self.list.scroll_to(gpui::ListOffset::default());
                self.search(cx);
            }
            Act::OpenOnly => {
                if !self.statuses.is_empty() {
                    self.statuses.clear();
                    self.list.scroll_to(gpui::ListOffset::default());
                    self.search(cx);
                }
            }
            Act::AgentsUseIt(on) => {
                self.agents_use_it = Some(on);
                self.run("agents-use-it", move |client| client.set_use_work_queue(on), move |this, done, _| match done {
                    Ok(now) => this.agents_use_it = Some(now.use_work_queue),
                    Err(error) => {
                        this.agents_use_it = Some(!on);
                        this.problem = Some(said(&error));
                    }
                }, cx);
            }
            Act::ShowDeleted(on) => {
                self.show_deleted = on;
                self.search(cx);
            }
            Act::Set { item, mut change } => {
                // One at a time for an item: while one is on its way, the latest wanted waits
                // behind it (what's said later wins, field by field) and goes when it answers.
                if self.busy.contains(&item) {
                    let waiting = self.waiting.entry(item).or_default();
                    merge(waiting, &change);
                } else {
                    let draft_base = self.whole()
                        .filter(|whole| whole.item.id == item && self.editing_words())
                        .filter(|_| change.if_updated.is_none() && change.title.is_none() && change.body.is_none())
                        .map(|whole| whole.item.updated.at);
                    self.flying.insert(item.clone(), (*change).clone());
                    let asked = item.clone();
                    self.change_with_base(&item, move |client| {
                        // A property is independent of the draft. Try to prove we can
                        // advance the draft over this write. A version conflict means
                        // the property can still go, but the draft keeps its old base.
                        if let Some(base) = draft_base {
                            change.if_updated = Some(base);
                            match client.change_work_item(&asked, &change) {
                                Err(kuvo_box::Error::Refused(why)) if why.reason.as_deref() == Some("changed-meanwhile") => {
                                    change.if_updated = None;
                                }
                                answer => return answer.map(|item| (item, Some(base))),
                            }
                        }
                        client.change_work_item(&asked, &change).map(|item| (item, None))
                    }, cx);
                }
            }
            // (Neither while a change to it is on its way: `change` takes one at a time.)
            Act::Delete(item) => {
                let asked = item.clone();
                self.change(&item, move |client| client.delete_work_item(&asked), cx);
            }
            Act::Restore(item) => {
                let asked = item.clone();
                self.change(&item, move |client| client.restore_work_item(&asked), cx);
            }
            Act::New if self.return_to_draft.is_none() => {
                // (What's being written on the page under it is saved, as leaving it does.)
                self.leave_writing(cx);
                self.title.update(cx, |field, cx| field.set_text("", cx));
                // (Files go with a new one where this computer keeps them.)
                let attaching = self.client.gate().has("work-queue.attachments");
                self.body_composer.update(cx, |composer, cx| {
                    composer.clear_attachments(cx);
                    composer.set_attaching(attaching, cx);
                });
                self.body.update(cx, |field, cx| field.set_text("", cx));
                // What the box says a new item starts as (`new`), shown and sent, so what's shown
                // is what's made; then as the list shown: its status, or its label.
                let starts = self.queue().and_then(|said| said.new.clone());
                self.draft = Draft { status: starts.as_ref().map(|starts| starts.status.clone()), priority: starts.map(|starts| starts.priority), ..Draft::default() };
                // (Statuses picked: one of theirs, so the new item is in the list it's made from.)
                if let Some(first) = self.statuses.first()
                    && self.draft.status.as_ref().is_none_or(|starts| !self.statuses.contains(starts))
                    && self.lists_status(first)
                {
                    self.draft.status = Some(first.clone());
                }
                if let Scope::Label(id) = &self.scope
                    && self.label(id).is_some()
                {
                    self.draft.labels = vec![id.clone()];
                }
                self.created = None;
                for field in [&self.title, &self.body] {
                    field.update(cx, |field, _| field.set_within(Some("New Item".into())));
                }
                self.open_sheet(Sheet::New, Some(self.title.focus_handle(cx)));
            }
            Act::New => {}
            Act::NewIn(status) => {
                self.act(Act::New, cx);
                if self.sheet == Some(Sheet::New) {
                    self.draft.status = Some(status);
                }
            }
            Act::Search(open) => {
                self.wants_focus = Some(if open { self.search.focus_handle(cx) } else { self.focus.clone() });
            }
            Act::ToggleEditorSize => self.enlarged = !self.enlarged,
            Act::Pick { target, field } => self.open_picker(target, field, cx),
            Act::ClosePicker => self.close_picker(cx),
            Act::CreateMore(on) => self.create_more = on,
            Act::NewLabel => {
                self.name.update(cx, |field, cx| field.set_text("", cx));
                self.label_color = None;
                self.open_sheet(Sheet::NewLabel, Some(self.name.focus_handle(cx)));
            }
            Act::EditLabel(id) => {
                let Some(label) = self.label(&id).cloned() else { return };
                self.name.update(cx, |field, cx| {
                    let end = label.name.len();
                    field.set_text(label.name.clone(), cx);
                    field.select_range(0..end, cx);
                });
                self.label_color = Some(label.color);
                self.open_sheet(Sheet::EditLabel(id), Some(self.name.focus_handle(cx)));
            }
            Act::RemoveLabel(id) => {
                if self.label(&id).is_some() {
                    self.open_sheet(Sheet::RemoveLabel(id), None);
                }
            }
            Act::LabelColor(color) => self.label_color = color,
            Act::StartEmpty => self.open_sheet(Sheet::StartEmpty, None),
            Act::EditNote(note) => self.edit_note(&note, cx),
            Act::Reply(comment) => self.open_reply(comment, cx),
            Act::DeleteNote(note) => {
                if let Some(whole) = self.whole().filter(|whole| whole.notes.iter().any(|each| each.id == note)) {
                    let item = whole.item.id.clone();
                    self.leave_writing(cx);
                    self.open_sheet(Sheet::DeleteNote { item, note }, None);
                }
            }
        }
        self.rebuild(cx);
    }

    /// A change to one item: busy while it goes, then the box's answer drawn, or its refusal over
    /// the page. One at a time for an item.
    fn change(&mut self, item: &str, work: impl FnOnce(&BoxClient) -> kuvo_box::Result<Item> + Send + 'static, cx: &mut Context<Self>) {
        self.change_with_base(item, move |client| work(client).map(|item| (item, None)), cx);
    }

    /// The optional version is the base the computer confirmed for this write.
    fn change_with_base(&mut self, item: &str, work: impl FnOnce(&BoxClient) -> kuvo_box::Result<(Item, Option<f64>)> + Send + 'static, cx: &mut Context<Self>) {
        if !self.busy.insert(item.to_owned()) { return; }
        self.problem = self.page_words().and_then(item_page::ItemWords::failed);
        let id = item.to_owned();
        self.run(
            format!("change-{item}"),
            work,
            move |this, answer, cx| {
                this.busy.remove(&id);
                this.flying.remove(&id);
                match answer {
                    Ok((now, base)) => {
                        this.advance_drafts(&id, base, now.updated.at, cx);
                        this.took(now, cx);
                    }
                    Err(error) => {
                        // (What waited behind a change the box refused isn't sent after it.)
                        this.waiting.remove(&id);
                        // Why not, over the list or its own page; over another item's page, nothing
                        // is said (nothing changed, and it wouldn't say of what).
                        if matches!(&this.shown, Shown::List(_)) || this.shown == Shown::Item(id.clone()) {
                            this.problem = Some(said(&error));
                        }
                    }
                }
                this.send_waiting(&id, cx);
            },
            cx,
        );
    }

    /// An item as the box answered it, drawn at once; its place, the counts and whatever else
    /// changed with it are the box's to say, read again (and searched again, where something is).
    fn took(&mut self, mut now: Item, cx: &mut Context<Self>) {
        let id = now.id.clone();
        // A change's answer says nothing of its sessions (the box names each "New Session", none
        // at work): what's known of them here is kept until the view is read again.
        // (Nor of its place among sub-items, which a list's rows say.)
        if let Some(known) = self.item(&id).or_else(|| self.queue().and_then(|said| said.items.iter().find(|item| item.id == id))) {
            now.under = now.under.take().or_else(|| known.under.clone());
            now.sub_items = now.sub_items.or(known.sub_items);
        }
        if let Some(known) = self.item(&id).map(|item| item.sessions.clone()) {
            for session in &mut now.sessions {
                if let Some(known) = known.iter().find(|known| known.session == session.session) {
                    *session = known.clone();
                }
            }
        }
        let place = |said: &mut QueueSaid, add: bool| {
            let listed = said.items.iter().position(|item| item.id == id);
            let removed = said.removed.iter().position(|item| item.id == id);
            match (now.removed.is_some(), listed, removed) {
                (false, Some(at), _) => said.items[at] = now.clone(),
                (false, None, was) => {
                    if let Some(at) = was {
                        said.removed.remove(at);
                    }
                    if add || was.is_some() {
                        said.items.push(now.clone());
                    }
                }
                (true, was, None) => {
                    if let Some(at) = was {
                        said.items.remove(at);
                    }
                    if add || was.is_some() {
                        said.removed.insert(0, now.clone());
                    }
                }
                (true, _, Some(at)) => said.removed[at] = now.clone(),
            }
        };
        if let Reading::Ready(said) = &mut self.said {
            place(said, true);
        }
        // (What a search found: changed where it's listed; whether it still matches, or does now,
        // is the box's to say.)
        if let Reading::Ready(found) = &mut self.found {
            place(found, false);
        }
        if let Reading::Ready(whole) = &mut self.whole
            && whole.item.id == id
        {
            // (Moved: the box's main button is for where it was, until it's read again.)
            if whole.item.status != now.status {
                whole.finish = None;
            }
            whole.item = now;
        }
        cx.emit(QueueEvent::Changed);
        self.search(cx);
        // The item's page: what it says now, whole.
        if self.shown == Shown::Item(id) {
            self.read_newest(cx);
        }
    }

    /// The labels as the box answered them, drawn at once.
    fn took_labels(&mut self, labels: Vec<Label>, cx: &mut Context<Self>) {
        if let Reading::Ready(said) = &mut self.said {
            said.labels = labels.clone();
        }
        if let Reading::Ready(found) = &mut self.found {
            found.labels = labels;
        }
        cx.emit(QueueEvent::Changed);
        self.search(cx);
    }

    fn open_sheet(&mut self, sheet: Sheet, focus: Option<FocusHandle>) {
        self.sheet_opened += 1;
        self.enlarged = false;
        self.suggestions_dismissed = false;
        self.suggestion_at = 0;
        self.text_focus = None;
        self.sheet = Some(sheet);
        self.picker = None;
        self.sheet_error = None;
        self.saving = false;
        self.sheet_waits = false;
        self.problem = None;
        self.wants_focus = Some(focus.unwrap_or_else(|| self.sheet_focus.clone()));
    }

    pub fn close_sheet(&mut self, cx: &mut Context<Self>) {
        // (One whose change is on its way stays until the box answers.)
        if self.saving {
            return;
        }
        self.sheet_waits = false;
        // (New Item's own fields: nothing else is written in them.)
        if self.sheet == Some(Sheet::New) {
            self.body_composer.update(cx, |composer, cx| composer.clear_attachments(cx));
            // (What's left in them isn't a person's any more: they let it go, or it was made.)
            for field in [&self.title, &self.body] {
                field.update(cx, |field, cx| {
                    field.set_within(None);
                    field.set_text(field.text().to_owned(), cx);
                });
            }
        }
        self.sheet = None;
        self.picker = None;
        self.sheet_error = None;
        self.wants_focus = Some(self.focus.clone());
        cx.notify();
    }

    /// The sheet's Save: sent to the box as written, less the space around it (what an item or a
    /// label may be called is the box's to say), the sheet staying until it answers.
    pub fn save_sheet(&mut self, cx: &mut Context<Self>) {
        if self.saving || matches!(&self.sheet, Some(Sheet::DeleteNote { item, .. }) if self.busy.contains(item)) {
            return;
        }
        let Some(sheet) = self.sheet.clone() else { return };
        // What's in the sheet is what goes: a file still being added is waited for (Cancel still works).
        if sheet == Sheet::New && self.body_composer.read(cx).waiting_for_item_files() {
            self.sheet_waits = true;
            self.sheet_error = None;
            cx.notify();
            return;
        }
        let (title, name) = (self.title.read(cx).text().trim().to_owned(), self.name.read(cx).text().trim().to_owned());
        let files = self.body_composer.read(cx).item_attachments().map(|(key, path)| (key, path.clone())).collect();
        let (body, paths) = if sheet == Sheet::New {
            attachments::for_save(self.body.read(cx).text().trim(), files)
        } else {
            (String::new(), Vec::new())
        };
        self.saving = true;
        self.sheet_error = None;
        self.picker = None;
        let (draft, color) = (self.draft.clone(), self.label_color.clone());
        let (sent, opened) = (sheet.clone(), self.sheet_opened);
        enum Answer {
            Item(Box<kuvo_box::Result<Item>>),
            Labels(kuvo_box::Result<Vec<Label>>),
            Started(kuvo_box::Result<()>),
        }
        let pasted = crate::pasted::folder(cx);
        // (Under its own name: a later sheet's save never drops this one's answer.)
        self.run(
            format!("sheet-{opened}"),
            move |client| {
                let files = match kuvo_box::parts::carried(&paths, client.here(), &|path| path.starts_with(&pasted)) {
                    Ok(files) => files,
                    Err(error) => return Answer::Item(Box::new(Err(kuvo_box::Error::BadAnswer(error)))),
                };
                match &sheet {
                    Sheet::New => Answer::Item(Box::new(client.add_work_item(&NewItem { title, body, files, status: draft.status, priority: draft.priority, labels: draft.labels, assignee: draft.assignee, due: draft.due }))),
                    Sheet::NewLabel => Answer::Labels(client.add_label(&name, color.as_deref()).map(|(labels, _)| labels)),
                    Sheet::EditLabel(id) => Answer::Labels(client.change_label(id, Some(&name), color.as_deref()).map(|(labels, _)| labels)),
                    Sheet::RemoveLabel(id) => Answer::Labels(client.remove_label(id).map(|(labels, _)| labels)),
                    Sheet::DeleteNote { item, note } => Answer::Item(Box::new(client.delete_work_note(item, note))),
                    Sheet::StartEmpty => Answer::Started(client.start_work_queue_empty()),
                }
            },
            move |this, answer, cx| {
                // The sheet it was sent from, still open where it was: it closes, or says why not.
                let its_sheet = this.sheet.is_some() && this.sheet_opened == opened;
                if its_sheet {
                    this.saving = false;
                }
                let mut made = None;
                let failed = match answer {
                    Answer::Item(item) => match *item {
                        Ok(item) => {
                            // A comment deleted: gone at once; the item is read again whole.
                            if let Sheet::DeleteNote { item, note } = &sent {
                                this.note_changed(item, note, None);
                            }
                            made = item.label();
                            this.took(item, cx);
                            None
                        }
                        Err(error) => Some(said(&error)),
                    },
                    Answer::Labels(Ok(labels)) => {
                        this.took_labels(labels, cx);
                        // A label that's gone takes its list with it: back to the whole queue.
                        if let Sheet::RemoveLabel(id) = &sent
                            && this.shown == Shown::List(Scope::Label(id.clone()))
                        {
                            cx.emit(QueueEvent::Select(None));
                        }
                        None
                    }
                    Answer::Labels(Err(error)) => Some(said(&error)),
                    // (Read again either way: refused, the list may be back.)
                    Answer::Started(started) => {
                        cx.emit(QueueEvent::ReadAgain);
                        started.err().map(|error| said(&error))
                    }
                };
                match failed {
                    // Create more: it stays, its text cleared for the next one.
                    None if its_sheet && sent == Sheet::New && this.create_more => {
                        this.title.update(cx, |field, cx| field.set_text("", cx));
                        this.body_composer.update(cx, |composer, cx| composer.clear_attachments(cx));
                        this.body.update(cx, |field, cx| field.set_text("", cx));
                        this.created = Some(made.map_or_else(|| "Added.".to_owned(), |label| format!("Added {label}.")));
                        this.wants_focus = Some(this.title.focus_handle(cx));
                    }
                    None if its_sheet => {
                        this.sheet = None;
                        this.wants_focus = Some(this.focus.clone());
                    }
                    // (Gone elsewhere meanwhile: nothing is said over another page.)
                    Some(why) if its_sheet => {
                        this.sheet_error = Some(why);
                        // (A comment gone or changed meanwhile, as it may be: read again.)
                        if matches!(sent, Sheet::DeleteNote { .. }) {
                            this.read_newest(cx);
                        }
                        // The keyboard goes back to its first field, to put it right.
                        this.wants_focus = Some(match sent {
                            Sheet::New => this.title.focus_handle(cx),
                            Sheet::NewLabel | Sheet::EditLabel(_) => this.name.focus_handle(cx),
                            Sheet::RemoveLabel(_) | Sheet::DeleteNote { .. } | Sheet::StartEmpty => this.sheet_focus.clone(),
                        });
                    }
                    _ => {}
                }
            },
            cx,
        );
        self.rebuild(cx);
    }
}

/// Whether `read` brings less of an item than `shown` does: its computer went away, or didn't bring
/// the rest.
fn brings_less(read: &Whole, shown: &Whole) -> bool {
    (read.told && !shown.told) || (read.partial && !shown.partial)
}

/// Puts an item read whole in place of an older copy in a view; whether that moved anything.
fn adopt(said: &mut QueueSaid, item: &Item) -> bool {
    let Some(listed) = said.items.iter_mut().find(|each| each.id == item.id) else { return false };
    if listed.updated.at >= item.updated.at || listed.removed.is_some() != item.removed.is_some() {
        return false;
    }
    // (A whole read's sessions are the box's, as a list's are; its place among sub-items is the list's.)
    let (under, sub_items) = (listed.under.take(), listed.sub_items);
    *listed = Item { under, sub_items, ..item.clone() };
    true
}

/// Puts what `later` says over what `wanted` says, field by field.
fn merge(wanted: &mut ItemChange, later: &ItemChange) {
    macro_rules! over {
        ($($field:ident),*) => { $(if later.$field.is_some() { wanted.$field = later.$field.clone(); })* };
    }
    over!(title, body, status, priority, labels, assignee, due);
    wanted.remove_inline_images.extend(later.remove_inline_images.iter().cloned());
}

/// An outside source by name, from its kind (one this doesn't know, as the box wrote it).
pub fn source_name(kind: &str) -> String {
    match kind {
        "github" => "GitHub issues".to_owned(),
        "github-pr" => "GitHub pull requests".to_owned(),
        other => other.to_owned(),
    }
}
