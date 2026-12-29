//! An item's page: its place in the list it was opened from (`1 / 4`, Up and Down), its title and
//! description written in place, its sub-items, and its activity (what happened to it, with its
//! comments and their replies, and a comment to add); beside them, its properties, labels, related
//! items and the sessions working on it (under the description where the window is narrow).
//!
//! Everything on it is the box's: a change goes to the item's route (`PATCH`), and a title or
//! description is saved only over the item as it was when the writing began (`ifUpdated`): changed
//! meanwhile, it says so in one line and keeps what was written.

use std::collections::HashMap;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::accounts::said;
use kuvo_box::work_queue::{Item, ItemChange, Note, Whole, Who};
use kuvo_ui::{
    ActiveTheme, Card, Icon, IconName, IconSize, ListHeader, NavRow, StyledType, TypeSize,
    button::{Button, ButtonSize, ButtonStyle},
    menu::Tooltip,
    small::{LoadingLabel, spinner},
    theme::{radius, space},
    TextField, TextFieldEvent,
};

use super::marks::{SessionOf, label_chip, session_of_mark, status_mark};
use super::{Act, QueueView, Shown, Target, attachments, picker::Field};
use crate::areas::Reading;
use crate::dots::Dot;
use crate::composer::Composer;

actions!(queue_item_page, [NextItem, PreviousItem, FindItems]);

pub(super) fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("down", NextItem, Some("QueueItemPage")),
        gpui::KeyBinding::new("up", PreviousItem, Some("QueueItemPage")),
        gpui::KeyBinding::new("cmd-f", FindItems, Some("QueueList")),
    ]);
}

/// Wider than this, the page's properties are a column beside it; narrower, under its description.
pub(super) const TWO_COLUMNS: f32 = 700.;

/// The face beside a note's name: the list's, for who an item is for.
const NOTE_FACE: gpui::Pixels = px(18.);

/// Where both columns start under the page's buttons: its title's first line and "Properties" level.
const COLUMNS_TOP: gpui::Pixels = space::S2;

/// The page's own state; its title and description are the item's own ([`ItemWords`]).
#[derive(Default)]
pub(super) struct Page {
    /// The list it was opened from, in that list's order: what Up and Down walk.
    pub walk: Vec<String>,
    /// The item the page was made for.
    pub filled: Option<String>,
    /// Which of its fields has the keyboard.
    pub writing: Option<Spot>,
    /// A file save returns the item without the new description's permanent links.
    pub file_refresh: FileRefresh,
    pub comment: Option<Entity<Composer>>,
    pub replies: HashMap<String, Entity<Composer>>,
    /// The comments whose reply box is open (Reply was clicked), by their key.
    pub replying: Vec<String>,
    /// Reads again of an item whose computer answers but whose read didn't bring the rest.
    pub rereads: u8,
    /// When it was last read for its ages, and the moment it's next read for them (ms).
    pub ages_read: f64,
    pub ages_due: Option<f64>,
    /// The note being written again in its place (its id), in its own box; and whether its
    /// change is on its way.
    pub note_editing: Option<(String, Entity<Composer>)>,
    pub note_saving: bool,
}

#[derive(Default)]
pub(super) enum FileRefresh {
    #[default]
    Current,
    Reading,
    Failed(String),
}

/// A comment or a reply whose Send was pressed, until it's there.
pub(super) struct Sending {
    item: String,
    /// Its box: "comment", or the key of the comment it answers.
    key: String,
    composer: Entity<Composer>,
    remote: bool,
    stage: Stage,
}

enum Stage {
    /// A file is still being added to it: it goes when that's there.
    Files { _ready: gpui::Subscription },
    Going,
    /// It didn't go, and its item isn't shown: said once it is, with what was written.
    Failed(Option<String>),
}

/// Whether a comment's box has words or files in it.
fn holds(composer: &Entity<Composer>, cx: &gpui::App) -> bool {
    let composer = composer.read(cx);
    !composer.field().read(cx).text().trim().is_empty() || composer.item_attachments().next().is_some()
}

/// Runs `act` on Escape in a comment's box. (Its field takes the key, and says so.)
fn on_escape(composer: &Entity<Composer>, cx: &mut Context<QueueView>, act: impl Fn(&mut QueueView, &mut Context<QueueView>) + 'static) {
    let field = composer.read(cx).field().clone();
    cx.subscribe(&field, move |this, _, event: &TextFieldEvent, cx| {
        if matches!(event, TextFieldEvent::Cancel) { act(this, cx); }
    }).detach();
}

/// A field written in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Title,
    Body,
}

impl Spot {
    fn at(self) -> usize {
        self as usize
    }

    fn name(self) -> &'static str {
        match self {
            Spot::Title => "title",
            Spot::Body => "body",
        }
    }
}

/// One item's title and description as written on its page, in fields of its own: what's written
/// in them stays with that item, never another's or New Item's, and is kept while it isn't saved
/// (on disk too, [`crate::unsent`], so a restart keeps it). A save's answer comes back to them.
pub(super) struct ItemWords {
    pub title: Entity<TextField>,
    pub composer: Entity<Composer>,
    pub body: Entity<TextField>,
    /// The description is open to write in.
    pub editing_body: bool,
    /// Each field's words, by [`Spot`].
    spots: [Unsaved; 2],
    /// A title not saved, put aside while the item can't be written: its own title shows then.
    parked: Option<String>,
    /// How many files the description held when last noted: a change of them is the person's.
    files: usize,
    _subscriptions: Vec<Subscription>,
}

/// What's become of a field's words.
#[derive(Default)]
struct Unsaved {
    /// They're the person's, not what the item says: kept until they're saved.
    kept: bool,
    /// The item as it was when they were taken up (`updated.at`): saved over that.
    since: Option<f64>,
    held: Option<Held>,
}

#[derive(Clone, Debug, PartialEq)]
enum Held {
    /// On their way to be saved.
    Saving,
    /// To be saved after this item's outstanding change, even if its page has closed.
    Waiting { remote: bool, unchanged: bool },
    /// Refused: the item changed meanwhile.
    Meanwhile,
    /// Not saved, and why.
    Failed(String),
}

impl ItemWords {
    fn new(id: &str, client: kuvo_box::BoxClient, cx: &mut Context<QueueView>) -> ItemWords {
        // (As many lines as it takes: past a limit it would scroll, and lose its start.)
        let title = cx.new(|cx| TextField::new(cx).bare().title().multi_line(1, usize::MAX).submits_on_enter(true).placeholder("Item title"));
        let composer = cx.new(|cx| Composer::item(client, cx));
        let body = composer.read(cx).field().clone();
        let (at_title, at_body, at_files, at_body_kept) = (id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned());
        let subscriptions = vec![
            cx.subscribe(&title, move |this: &mut QueueView, _, event: &TextFieldEvent, cx| match event {
                // Return in the title goes on to the description; ⌘↩ saves.
                TextFieldEvent::Submit(_) => {
                    if this.shown == Shown::Item(at_title.clone()) && this.sheet.is_none() {
                        this.write_body(cx);
                    }
                }
                TextFieldEvent::Cancel => this.close_sheet(cx),
                TextFieldEvent::Changed => this.note_words(&at_title, Spot::Title, cx),
            }),
            cx.subscribe(&body, move |this: &mut QueueView, field, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Cancel => this.close_sheet(cx),
                TextFieldEvent::Changed => {
                    this.note_words(&at_body, Spot::Body, cx);
                    this.refresh_draft_mentions(&field, cx);
                }
                TextFieldEvent::Submit(_) => {}
            }),
            cx.observe(&composer, move |this: &mut QueueView, composer, cx| {
                // (Files added or taken off are written; anything else it redraws isn't.)
                let count = composer.read(cx).item_attachments().count();
                if let Some(words) = this.pages.get_mut(&at_files)
                    && words.files != count
                {
                    words.files = count;
                    this.note_words(&at_files, Spot::Body, cx);
                }
                if !composer.read(cx).waiting_for_item_files()
                    && let Some(words) = this.pages.get(&at_files)
                    && matches!(words.spots[Spot::Body.at()].held, Some(Held::Waiting { .. }))
                {
                    // Its page may be gone by the time a paste finishes.
                    words.keep_on_disk(&at_files, Spot::Body, cx);
                    match composer.update(cx, |composer, _| composer.take_item_files_failed()) {
                        // (It stays open as written, never saved without what was pasted.)
                        Some(why) => this.description_stays(&at_files, format!("{why} The description wasn’t saved. Add the picture again, or save it without."), cx),
                        None => this.send_waiting(&at_files, cx),
                    }
                }
                cx.notify();
            }),
        ];
        let mut words = ItemWords { title, composer, body, editing_body: false, spots: Default::default(), parked: None, files: 0, _subscriptions: subscriptions };
        // What was written and not saved before the app restarted (or this window closed).
        for spot in [Spot::Title, Spot::Body] {
            let Some((since, kept)) = crate::unsent::draft_under(&kept_key(&at_body_kept, spot), cx) else { continue };
            if spot == Spot::Body && !kept.files.is_empty() {
                words.composer.update(cx, |composer, cx| composer.restore_item_files(&kept, cx));
                words.files = words.composer.read(cx).item_attachments().count();
            }
            words.field(spot).update(cx, |field, cx| field.set_text(kept.words, cx));
            words.spots[spot.at()] = Unsaved { kept: true, since: since.parse().ok(), held: None };
            words.editing_body |= spot == Spot::Body;
        }
        words
    }

    fn text<'a>(&'a self, spot: Spot, cx: &'a gpui::App) -> &'a str {
        if spot == Spot::Title && let Some(title) = &self.parked {
            return title;
        }
        self.field(spot).read(cx).text()
    }

    /// Replace the whole draft together, including when just its base version changed.
    fn keep_on_disk(&self, id: &str, spot: Spot, cx: &mut gpui::App) {
        let prefix = kept_key(id, spot);
        let state = &self.spots[spot.at()];
        crate::unsent::forget_words(&prefix, |_| false, cx);
        if !state.kept { return; }
        let mut draft = crate::unsent::Written { words: self.text(spot, cx).to_owned(), ..Default::default() };
        if spot == Spot::Body {
            for (key, path) in self.composer.read(cx).item_attachments() {
                draft.files.push(path.clone());
                draft.names.push((path.clone(), key.to_string()));
            }
        }
        let version = state.since.map(|at| at.to_string()).unwrap_or_default();
        crate::unsent::keep_draft(format!("{prefix}{version}"), Some(draft), cx);
    }

    fn field(&self, spot: Spot) -> &Entity<TextField> {
        match spot {
            Spot::Title => &self.title,
            Spot::Body => &self.body,
        }
    }

    /// Whether anything in them isn't the item's: words kept, on their way or refused, or the
    /// description open to write in.
    fn holds(&self) -> bool {
        self.editing_body || self.parked.is_some() || self.spots.iter().any(|spot| spot.kept || spot.held.is_some())
    }

    fn meanwhile(&self, spot: Spot) -> bool {
        self.spots[spot.at()].held == Some(Held::Meanwhile)
    }

    /// Whether a field's words are on their way to be saved, or wait to go.
    fn saving(&self, spot: Spot) -> bool {
        matches!(self.spots[spot.at()].held, Some(Held::Saving | Held::Waiting { .. }))
    }

    /// Why its words couldn't be saved, where one couldn't.
    pub(super) fn failed(&self) -> Option<String> {
        self.spots.iter().find_map(|spot| match &spot.held {
            Some(Held::Failed(why)) => Some(why.clone()),
            _ => None,
        })
    }
}

/// Where an item's field's words are kept on disk: under this, then the moment they were written over.
fn kept_key(id: &str, spot: Spot) -> String {
    format!("work-item:{id}:{}@", spot.name())
}

/// Whether an item may be written from here, as its box says.
fn writable(whole: &Whole) -> bool {
    whole.item.can.edit && !whole.told
}

/// One line of an item's activity: something that happened, or a comment with its replies.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// What happened, at `at`, and when as the box words it ("3h ago").
    Happened { at: f64, words: String, when: Option<String> },
    /// A comment (`ix`: its place among the item's notes) and its replies.
    Comment { ix: usize, note: Note, replies: Vec<Note> },
}

fn who(by: &Who) -> String {
    if by.user { "You".into() } else { by.name.clone().unwrap_or_else(|| "Someone".into()) }
}

/// What a link's kind says, from the item's side.
pub(super) fn relation_words(kind: &str) -> &'static str {
    match kind {
        "related" => "Related",
        "blocks" => "Blocks",
        "blocked-by" => "Blocked by",
        "duplicate-of" => "Duplicate of",
        "duplicated-by" => "Duplicated by",
        "sub-of" => "Sub-item of",
        "parent-of" => "Parent of",
        "mentions" => "Mentions",
        "mentioned-in" => "Mentioned in",
        _ => "Linked to",
    }
}

impl QueueView {
    // MARK: What it shows

    /// What happened to it and what was said of it, oldest first: its history as the box keeps it,
    /// and its comments, each with its replies (a reply whose comment is gone stands as a comment).
    pub fn activity(&self) -> Vec<Entry> {
        let Some(whole) = self.whole() else { return Vec::new() };
        // As the box says it, in its order (#5622).
        // (A comment by its id: one deleted here meanwhile isn't drawn.)
        let note = |id: &str| whole.notes.iter().position(|note| note.id == id);
        whole.activity
            .iter()
            .filter_map(|entry| match (&entry.words, &entry.note) {
                (Some(words), _) => Some(Entry::Happened { at: entry.at, words: words.clone(), when: entry.at_words.clone() }),
                (None, Some(id)) => {
                    let ix = note(id)?;
                    let replies = entry.replies.iter().filter_map(|reply| note(reply)).map(|at| whole.notes[at].clone()).collect();
                    Some(Entry::Comment { ix, note: whole.notes[ix].clone(), replies })
                }
                (None, None) => None,
            })
            .collect()
    }

    /// The items the page walks: the list it was opened from, else the item's status group, in
    /// the box's order.
    pub fn walk(&self) -> Vec<String> {
        let Shown::Item(id) = &self.shown else { return Vec::new() };
        if self.page.walk.contains(id) {
            return self.page.walk.clone();
        }
        let Some(item) = self.item(id) else { return Vec::new() };
        // (The list under it may be of a label it doesn't wear, as when a link opened it.)
        let lists = |said: &&kuvo_box::work_queue::QueueSaid| said.items.iter().any(|each| each.id == *id);
        self.view().filter(lists).or(self.queue()).map(|said| said.items.iter().filter(|each| each.status == item.status).map(|each| each.id.clone()).collect()).unwrap_or_default()
    }

    /// Where it is in what the page walks: its place (from 1) and how many there are.
    pub fn place(&self) -> Option<(usize, usize)> {
        let Shown::Item(id) = &self.shown else { return None };
        let walk = self.walk();
        Some((walk.iter().position(|each| each == id)? + 1, walk.len()))
    }

    /// Goes to the item before or after this one; nothing past either end.
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some((at, count)) = self.place() else { return };
        let next = at as isize - 1 + by;
        if next < 0 || next as usize >= count { return; }
        let walk = self.walk();
        self.page.walk = walk.clone();
        cx.emit(super::QueueEvent::Select(Some(format!("item:{}", walk[next as usize]))));
    }

    /// The list rows' items, in order, as what an item opened from them walks.
    pub fn listed(&self) -> Vec<String> {
        self.rows.iter().filter_map(|row| match row {
            super::Row::Item { item, deleted: false, .. } => Some(item.id.clone()),
            _ => None,
        }).collect()
    }

    // MARK: Writing in place

    /// The shown item's title and description fields, where its page is what's written in now
    /// (not New Item's sheet over it).
    pub(super) fn page_words(&self) -> Option<&ItemWords> {
        let Shown::Item(id) = &self.shown else { return None };
        if self.sheet == Some(super::Sheet::New) && self.return_to_draft.is_none() { return None; }
        self.pages.get(id)
    }

    /// The description being written now, and its files: the item page's, or New Item's.
    pub(super) fn description(&self) -> (Entity<TextField>, Entity<Composer>) {
        match self.page_words() {
            Some(words) => (words.body.clone(), words.composer.clone()),
            None => (self.body.clone(), self.body_composer.clone()),
        }
    }

    /// Fills the title and description from the item shown, where they hold nothing of the
    /// person's: its own fields, made as it's first shown, with anything kept for it in them.
    pub(super) fn fill_page(&mut self, cx: &mut Context<Self>) {
        let Shown::Item(id) = self.shown.clone() else { return };
        let new = self.page.filled.as_deref() != Some(&id);
        if new {
            // (The last item's next read for its ages isn't this one's.)
            self.tasks.remove("ages");
            // (A comment on its way keeps its own box, for its item.)
            let comment = self.page.comment.take().filter(|composer| !self.comments.iter().any(|each| each.composer == *composer));
            self.page = Page { walk: std::mem::take(&mut self.page.walk), filled: Some(id.clone()), comment, ..Page::default() };
            if let Some(comment) = &self.page.comment {
                comment.update(cx, |composer, cx| {
                    composer.clear_attachments(cx);
                    composer.field().update(cx, |field, cx| field.set_text("", cx));
                });
            }
            // This item's own that haven't gone are in their boxes again, with why.
            for each in self.comments.iter().filter(|each| each.item == id) {
                if each.key == "comment" {
                    self.page.comment = Some(each.composer.clone());
                } else {
                    self.page.replies.insert(each.key.clone(), each.composer.clone());
                    self.page.replying.push(each.key.clone());
                }
                if let Stage::Failed(Some(why)) = &each.stage { self.problem = Some(why.clone()); }
            }
            self.comments.retain(|each| each.item != id || !matches!(each.stage, Stage::Failed(_)));
            // (Another item's fields go once nothing in them is the person's.)
            self.pages.retain(|each, words| *each == id || words.holds());
            // Words of its own that couldn't be saved: why, said over its page again.
            if let Some(why) = self.pages.get(&id).and_then(ItemWords::failed) {
                self.problem = Some(why);
            }
        }
        if !self.pages.contains_key(&id) {
            let words = ItemWords::new(&id, self.client.clone(), cx);
            self.pages.insert(id.clone(), words);
        }
        let title = self.item(&id).map(|item| item.title.clone());
        let whole = self.whole().map(|whole| (whole.body.clone(), whole.item.can.attach, writable(whole)));
        let partial = self.whole().is_some_and(|whole| whole.partial) || !matches!(self.page.file_refresh, FileRefresh::Current);
        let writable = whole.as_ref().map(|(.., writable)| *writable);
        let writing = self.page.writing;
        let Some(words) = self.pages.get_mut(&id) else { return };
        // The title: what the item says, unless it's the person's. One the item can't take now is
        // put aside, its own shown, and comes back when it can.
        let mut target = None;
        if writable == Some(false) {
            if words.spots[Spot::Title.at()].kept && words.parked.is_none() {
                words.parked = Some(words.title.read(cx).text().to_owned());
            }
            target = title.clone();
        } else if writable == Some(true) && let Some(parked) = words.parked.take() {
            target = Some(parked);
        } else if writing != Some(Spot::Title) && !words.spots[Spot::Title.at()].kept {
            target = title.clone();
        }
        if let Some(target) = target
            && words.title.read(cx).text() != target
        {
            words.title.update(cx, |field, cx| field.set_text(target, cx));
        }
        let Some((body, attach, writable)) = whole else { return };
        if words.composer.read(cx).item_attaching() != attach {
            words.composer.update(cx, |composer, cx| composer.set_attaching(attach, cx));
        }
        if !partial && writing != Some(Spot::Body) && !words.spots[Spot::Body.at()].kept && words.body.read(cx).text() != body {
            // (Opened to read, from its start: not scrolled to its end.)
            words.body.update(cx, |field, cx| field.set_text_at_start(body.clone(), cx));
        }
        // Words kept that say what the item says now (saved by now, or written the same elsewhere)
        // are the item's again.
        if writable {
            let saved = [title.unwrap_or_default(), body];
            for spot in [Spot::Title, Spot::Body] {
                if partial && spot == Spot::Body { continue; }
                let state = &words.spots[spot.at()];
                let files = spot == Spot::Body && words.composer.read(cx).item_attachments().next().is_some();
                if state.kept && state.held.is_none() && writing != Some(spot) && !files && words.field(spot).read(cx).text().trim() == saved[spot.at()].trim() {
                    words.spots[spot.at()] = Unsaved::default();
                    words.keep_on_disk(&id, spot, cx);
                }
            }
        }
    }

    /// Notes whether a field of item `id` holds the person's words now, as it changes: kept (on
    /// disk too) until they're saved. Only while its page is shown and it can be written: what's
    /// put in it otherwise is the item's.
    pub(super) fn note_words(&mut self, id: &str, spot: Spot, cx: &mut Context<Self>) {
        let Some((saved, at)) = self.whole().filter(|whole| whole.item.id == id && writable(whole)).map(|whole| (match spot {
            Spot::Title => whole.item.title.clone(),
            Spot::Body => whole.body.clone(),
        }, whole.item.updated.at)) else { return };
        let Some(words) = self.pages.get_mut(id) else { return };
        let text = words.field(spot).read(cx).text().to_owned();
        let files = spot == Spot::Body && words.composer.read(cx).item_attachments().next().is_some();
        let kept = files || text.trim() != saved.trim();
        let state = &mut words.spots[spot.at()];
        // Undoing back to the displayed value while another value is in flight is
        // itself an edit. Keep the latest words until that write has settled.
        state.kept = kept || state.held.is_some();
        // (Words of the person's are always over the item as they saw it.)
        if kept && state.since.is_none() {
            state.since = Some(at);
        }
        words.keep_on_disk(id, spot, cx);
    }

    /// Whether something on the page is being written, or a change to an item is on its way.
    pub(super) fn being_written(&self) -> bool {
        self.editing_words() || self.page.note_editing.is_some() || !self.busy.is_empty()
    }

    pub(super) fn editing_words(&self) -> bool {
        let words = self.whole().filter(|whole| writable(whole)).and_then(|whole| self.pages.get(&whole.item.id));
        self.page.writing.is_some() || words.is_some_and(ItemWords::holds)
    }

    /// The page's line saying a save was refused as the item changed meanwhile, if it shows.
    pub fn changed_meanwhile(&self) -> bool {
        self.page_words().is_some_and(|words| words.meanwhile(Spot::Title) || words.meanwhile(Spot::Body))
    }

    /// Notes which field has the keyboard: one it leaves is saved.
    pub(super) fn follow_writing(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Item(_)) || self.sheet.is_some() { return; }
        let Some(words) = self.page_words() else { return };
        let now = if words.title.focus_handle(cx).is_focused(window) {
            Some(Spot::Title)
        } else if words.body.focus_handle(cx).is_focused(window) {
            Some(Spot::Body)
        } else {
            None
        };
        let was = self.page.writing;
        // (A picture opened from the field isn't leaving it: the keyboard comes back when it closes.)
        if was == now || (now.is_none() && crate::image_viewer::is_open(window, cx)) { return; }
        if let Some(spot) = was {
            self.save_spot(spot, cx);
        }
        self.page.writing = now;
        // New words are written over the item as it is now; kept ones over the item they were.
        let at = self.whole().map(|whole| whole.item.updated.at);
        if let (Some(spot), Some(at), Shown::Item(id)) = (now, at, &self.shown)
            && let Some(state) = self.pages.get_mut(id).map(|words| &mut words.spots[spot.at()])
            && !state.kept
        {
            state.since = Some(at);
        }
    }

    /// The page is left (another item, the list, New Item): the field being written is saved, as
    /// leaving it does. Its answer comes back to its own item.
    pub(crate) fn leave_writing(&mut self, cx: &mut Context<Self>) {
        if let Some(spot) = self.page.writing.take() {
            self.save_spot(spot, cx);
        }
    }

    /// Scrolls the page down to its activity (for a shot of it).
    #[cfg(feature = "shots")]
    pub fn scroll_page_to_activity(&mut self, cx: &mut Context<Self>) {
        self.page_scroll.set_offset(gpui::point(px(0.), px(-520.)));
        cx.notify();
    }

    /// Begins writing the description in place, as a press on it does.
    pub fn write_body(&mut self, cx: &mut Context<Self>) {
        self.fill_page(cx);
        if !self.whole().is_some_and(|whole| writable(whole) && !whole.partial) || !matches!(self.page.file_refresh, FileRefresh::Current) { return; }
        let Some(words) = self.whole().map(|whole| whole.item.id.clone()).and_then(|id| self.pages.get_mut(&id)) else { return };
        if words.saving(Spot::Body) { return; }
        words.editing_body = true;
        self.wants_focus = Some(words.body.focus_handle(cx));
        cx.notify();
    }

    /// Saves what a field says, if it's changed, over the item as it was when it was written.
    pub(super) fn save_spot(&mut self, spot: Spot, cx: &mut Context<Self>) {
        let since = self.page_words().and_then(|words| words.spots[spot.at()].since);
        self.save_written(spot, since, cx);
    }

    /// Saves it over the item as it is now: what a "changed meanwhile" line offers.
    pub(super) fn save_anyway(&mut self, spot: Spot, cx: &mut Context<Self>) {
        let now = self.whole().map(|whole| whole.item.updated.at);
        self.save_written(spot, now, cx);
    }

    /// Saves a field of the item shown over the item as it was at `base` (none: as it is).
    fn save_written(&mut self, spot: Spot, base: Option<f64>, cx: &mut Context<Self>) {
        let Some(whole) = self.whole().cloned() else { return };
        if !writable(&whole) { return; }
        let id = whole.item.id.clone();
        let Some(words) = self.pages.get_mut(&id) else { return };
        // (One on its way: what's written after it goes when it answers.)
        if words.saving(spot) { return; }
        let saved = match spot {
            Spot::Title => whole.item.title.trim().to_owned(),
            Spot::Body => whole.body.trim().to_owned(),
        };
        let text = words.field(spot).read(cx).text().trim().to_owned();
        let files = spot == Spot::Body && words.composer.read(cx).item_attachments().next().is_some();
        let waiting_for_files = spot == Spot::Body && words.composer.read(cx).waiting_for_item_files();
        let unchanged = text == saved && !files;
        if unchanged && !waiting_for_files {
            // Nothing changed: the item's again, and a problem saving it is over.
            words.spots[spot.at()] = Unsaved::default();
            if spot == Spot::Body {
                words.editing_body = false;
            }
            if words.failed().is_none() {
                self.problem = None;
            }
            words.keep_on_disk(&id, spot, cx);
            return;
        }
        let remote = whole.item.computer.is_some() || whole.told;
        if self.busy.contains(&id) || waiting_for_files {
            words.spots[spot.at()] = Unsaved { kept: true, since: base, held: Some(Held::Waiting { remote, unchanged }) };
            if spot == Spot::Body {
                words.editing_body = false;
            }
            return;
        }
        self.send_words(id, spot, base, remote, cx);
    }

    /// Item `id`'s description isn't saved, and why: it stays open to put right.
    fn description_stays(&mut self, id: &str, why: String, cx: &mut Context<Self>) {
        let Some(words) = self.pages.get_mut(id) else { return };
        words.spots[Spot::Body.at()].held = Some(Held::Failed(why.clone()));
        words.editing_body = true;
        if self.shown == Shown::Item(id.to_owned()) { self.problem = Some(why); }
        self.send_waiting(id, cx);
    }

    /// Sends what item `id`'s field says to its box, over the item as it was at `base`; what the
    /// box answers comes back to that item and field, wherever the window is by then.
    fn send_words(&mut self, id: String, spot: Spot, base: Option<f64>, remote: bool, cx: &mut Context<Self>) {
        let Some(words) = self.pages.get_mut(&id) else { return };
        let text = words.field(spot).read(cx).text().trim().to_owned();
        let mut change = ItemChange { if_updated: base, ..ItemChange::default() };
        let mut paths = Vec::new();
        match spot {
            Spot::Title => change.title = Some(text.clone()),
            Spot::Body => {
                let files = words.composer.read(cx).item_attachments().map(|(key, path)| (key, path.clone())).collect();
                let (body, carried) = attachments::for_save(&text, files);
                change.body = Some(body);
                paths = carried;
                words.editing_body = false;
            }
        }
        words.spots[spot.at()].held = Some(Held::Saving);
        let saved = change.body.clone().filter(|_| paths.is_empty());
        let pasted = crate::pasted::folder(cx);
        let guarded = base.is_some();
        self.busy.insert(id.clone());
        let asked = id.clone();
        self.run(
            // (Its own name: a save of the other field never takes this one's place.)
            format!("write-{id}-{}", spot.name()),
            move |client| {
                change.files = kuvo_box::parts::carried(&paths, client.here() && !remote, &|path| path.starts_with(&pasted)).map_err(kuvo_box::Error::BadAnswer)?;
                client.change_work_item(&asked, &change)
            },
            move |this, answer, cx| this.words_answered(id, spot, base, text, saved, guarded, remote, answer, cx),
            cx,
        );
    }

    /// What the box answered a save of item `id`'s field (`sent`, over the item at `base`): it
    /// touches that item's fields alone, and its page only where that's the one shown.
    #[allow(clippy::too_many_arguments)]
    fn words_answered(&mut self, id: String, spot: Spot, base: Option<f64>, sent: String, saved: Option<String>, guarded: bool, remote: bool, answer: kuvo_box::Result<Item>, cx: &mut Context<Self>) {
        self.busy.remove(&id);
        if let Ok(item) = &answer {
            self.advance_drafts(&id, base, item.updated.at, cx);
        }
        // A refused text edit leaves the person's property picks independent of it.
        let shown = self.shown == Shown::Item(id.clone());
        let writing = shown && self.page.writing == Some(spot);
        let Some(words) = self.pages.get_mut(&id) else {
            if let Ok(item) = answer { self.took(item, cx); }
            return self.send_waiting(&id, cx);
        };
        match answer {
            Ok(item) => {
                let more = words.text(spot, cx).trim() != sent;
                let again = more && !writing && (spot == Spot::Body || words.parked.is_none());
                let state = &mut words.spots[spot.at()];
                state.held = None;
                if more {
                    // Written further meanwhile: that goes too, over the item as this left it.
                    state.since = Some(item.updated.at);
                    state.kept = true;
                    words.keep_on_disk(&id, spot, cx);
                } else {
                    // Saved: the item's words now, and anything written next is over it as it is.
                    *state = Unsaved { since: Some(item.updated.at), ..Unsaved::default() };
                    if spot == Spot::Title { words.parked = None; }
                    if spot == Spot::Body {
                        // (Its files are the item's now, and what it says of them comes as it's read
                        // again: the field takes that. Taking them off here isn't writing.)
                        words.files = 0;
                        words.composer.update(cx, |composer, cx| composer.clear_attachments(cx));
                    }
                    words.keep_on_disk(&id, spot, cx);
                }
                // (Its own problem is over with it.)
                if shown && words.failed().is_none() {
                    self.problem = None;
                }
                // (Shown as saved until it's read again, not as it was.)
                if spot == Spot::Body && let Reading::Ready(shown) = &mut self.whole
                    && shown.item.id == item.id
                {
                    // The reply lacks the new file anchors. Only a whole read can
                    // make that description available for editing again.
                    if let Some(body) = saved {
                        shown.body = body;
                    } else {
                        self.page.file_refresh = FileRefresh::Reading;
                    }
                }
                let at = item.updated.at;
                self.took(item, cx);
                if again {
                    self.send_words(id.clone(), spot, Some(at), remote, cx);
                }
            }
            // Changed meanwhile: said in a line, and what was written stays to save again.
            Err(kuvo_box::Error::Refused(refusal)) if guarded && refusal.reason.as_deref() == Some("changed-meanwhile") => {
                words.spots[spot.at()].held = Some(Held::Meanwhile);
                words.editing_body |= spot == Spot::Body;
                if shown {
                    self.read_newest(cx);
                }
            }
            // Not saved: why is said over its page, and what was written stays in its field.
            Err(error) => {
                let why = said(&error);
                words.spots[spot.at()].held = Some(Held::Failed(why.clone()));
                words.editing_body |= spot == Spot::Body;
                if shown {
                    self.problem = Some(why);
                }
            }
        }
        self.send_waiting(&id, cx);
        if !shown && self.pages.get(&id).is_some_and(|words| !words.holds()) {
            self.pages.remove(&id);
        }
    }

    /// Only a successful conditional write proves no one else edited the item since `base`.
    pub(super) fn advance_drafts(&mut self, id: &str, base: Option<f64>, at: f64, cx: &mut Context<Self>) {
        let (Some(base), Some(words)) = (base, self.pages.get_mut(id)) else { return };
        for spot in [Spot::Title, Spot::Body] {
            let state = &mut words.spots[spot.at()];
            if state.since == Some(base) && state.held != Some(Held::Saving) {
                state.since = Some(at);
                if state.kept { words.keep_on_disk(id, spot, cx); }
            }
        }
    }

    /// One outstanding write per item. A field taken up again saves on its next blur.
    pub(super) fn send_waiting(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.busy.contains(id) { return; }
        if let Some(words) = self.pages.get_mut(id) {
            for spot in [Spot::Title, Spot::Body] {
                let state = &mut words.spots[spot.at()];
                let Some(Held::Waiting { remote, unchanged }) = state.held else { continue };
                if spot == Spot::Body && words.composer.read(cx).waiting_for_item_files() { continue; }
                // An otherwise unchanged field may have just had its file picker canceled.
                if unchanged && words.composer.read(cx).item_attachments().next().is_none() {
                    *state = Unsaved::default();
                    words.keep_on_disk(id, spot, cx);
                    continue;
                }
                state.held = None;
                if self.shown == Shown::Item(id.to_owned()) && self.page.writing == Some(spot)
                    || spot == Spot::Title && words.parked.is_some()
                {
                    continue;
                }
                let since = state.since;
                return self.send_words(id.to_owned(), spot, since, remote, cx);
            }
        }
        if let Some(change) = self.waiting.remove(id) {
            self.act(Act::Set { item: id.to_owned(), change: Box::new(change) }, cx);
        }
    }

    /// Sends a comment, or a reply to one (`key` names the comment it answers), as its box has it
    /// once the files being added to it are there.
    pub(super) fn send_comment(&mut self, reply: Option<String>, cx: &mut Context<Self>) {
        let Some(whole) = self.whole().cloned() else { return };
        let composer = match &reply {
            Some(key) => self.page.replies.get(key).cloned(),
            None => self.page.comment.clone(),
        };
        let Some(composer) = composer else { return };
        let (item, key) = (whole.item.id.clone(), reply.unwrap_or_else(|| "comment".into()));
        if self.comment_going(&item, &key) { return; }
        let remote = whole.item.computer.is_some() || whole.told;
        let stage = if composer.read(cx).waiting_for_item_files() {
            let (item, key) = (item.clone(), key.clone());
            Stage::Files { _ready: cx.observe(&composer, move |this, composer, cx| {
                if !composer.read(cx).waiting_for_item_files() { this.comment_files_ready(&item, &key, cx); }
            }) }
        } else {
            Stage::Going
        };
        let goes = matches!(stage, Stage::Going);
        self.comments.push(Sending { item: item.clone(), key: key.clone(), composer, remote, stage });
        if goes { self.post_comment(&item, &key, cx); }
        cx.notify();
    }

    fn comment_at(&self, item: &str, key: &str) -> Option<usize> {
        self.comments.iter().position(|each| each.item == item && each.key == key)
    }

    /// Whether what's in a comment's box (`key`) is on its way, or waits for its files.
    fn comment_going(&self, item: &str, key: &str) -> bool {
        self.comment_at(item, key).is_some()
    }

    /// The files a comment waited for are there, and it goes; or one couldn't be added, and it
    /// stays as written, saying so.
    fn comment_files_ready(&mut self, item: &str, key: &str, cx: &mut Context<Self>) {
        let Some(at) = self.comment_at(item, key).filter(|at| matches!(self.comments[*at].stage, Stage::Files { .. })) else { return };
        let composer = self.comments[at].composer.clone();
        let Some(why) = composer.update(cx, |composer, _| composer.take_item_files_failed()) else {
            self.comments[at].stage = Stage::Going;
            return self.post_comment(item, key, cx);
        };
        let what = if key == "comment" { "comment" } else { "reply" };
        self.comment_stays(at, None, cx);
        composer.update(cx, |composer, cx| composer.say_unsent(format!("{why} Your {what} wasn’t sent. Add the picture again, or send your {what} without it."), cx));
    }

    /// One that didn't go stays in its box; where its item isn't shown, until it is.
    fn comment_stays(&mut self, at: usize, why: Option<String>, cx: &mut Context<Self>) {
        if self.page.filled.as_ref() == Some(&self.comments[at].item) {
            self.comments.remove(at);
            if why.is_some() { self.problem = why; }
        } else {
            self.comments[at].stage = Stage::Failed(why);
        }
        cx.notify();
    }

    fn post_comment(&mut self, item: &str, key: &str, cx: &mut Context<Self>) {
        let Some(at) = self.comment_at(item, key) else { return };
        let (composer, remote) = (self.comments[at].composer.clone(), self.comments[at].remote);
        let written = composer.read(cx).field().read(cx).text().to_owned();
        let files: Vec<_> = composer.read(cx).item_attachments().map(|(at, path)| (at, path.clone())).collect();
        let keys: Vec<_> = files.iter().map(|(key, _)| *key).collect();
        let (text, paths) = attachments::for_save(written.trim(), files);
        if text.is_empty() {
            self.comments.remove(at);
            return;
        }
        let mut change = ItemChange { comment: Some((text, key.parse::<f64>().ok())), ..ItemChange::default() };
        let pasted = crate::pasted::folder(cx);
        let (id, item, key) = (item.to_owned(), item.to_owned(), key.to_owned());
        self.run(
            format!("comment-{item}-{key}"),
            move |client| {
                change.files = kuvo_box::parts::carried(&paths, client.here() && !remote, &|path| path.starts_with(&pasted)).map_err(kuvo_box::Error::BadAnswer)?;
                client.change_work_item(&id, &change)
            },
            move |this, answer, cx| {
                let Some(at) = this.comment_at(&item, &key) else { return };
                match answer {
                    Ok(changed) => {
                        this.comments.remove(at);
                        composer.update(cx, |composer, cx| composer.item_sent(&written, &keys, cx));
                        if this.page.filled.as_ref() == Some(&item) && !holds(&composer, cx) {
                            this.page.replying.retain(|each| each != &key);
                        }
                        this.took(changed, cx);
                    }
                    Err(error) => this.comment_stays(at, Some(said(&error)), cx),
                }
            },
            cx,
        );
    }

    /// The comment box of the item shown, and its Send pressed (the shots).
    pub fn comment_for_shot(&self) -> Option<Entity<Composer>> {
        self.page.comment.clone()
    }
    pub fn send_comment_for_shot(&mut self, cx: &mut Context<Self>) {
        self.send_comment(None, cx);
    }

    /// The item's comment as written, and what's said under it (for tests).
    pub fn comment_words(&self, cx: &gpui::App) -> Option<(String, Option<String>)> {
        let composer = self.page.comment.as_ref()?.read(cx);
        Some((composer.field().read(cx).text().to_owned(), composer.note().map(|note| note.text.to_string())))
    }

    /// Opens the box a comment (`key`) is answered in, with the keyboard in it.
    pub(super) fn open_reply(&mut self, key: String, cx: &mut Context<Self>) {
        self.fill_page(cx);
        let Some(attach) = self.whole().map(|whole| whole.item.can.attach) else { return };
        let composer = self.comment_box(Some(key.clone()), attach, cx);
        self.wants_focus = Some(composer.read(cx).field().focus_handle(cx));
        if !self.page.replying.contains(&key) {
            self.page.replying.push(key);
        }
        cx.notify();
    }

    /// Closes a reply's box again; one that holds something stays.
    fn close_reply(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.page.replies.get(key).is_some_and(|composer| holds(composer, cx)) { return; }
        self.page.replying.retain(|each| each != key);
        self.wants_focus = Some(self.focus.clone());
        cx.notify();
    }

    /// Whether the item's notes may be edited and deleted from here: its box can, and says so
    /// for it now.
    fn notes_editable(&self) -> bool {
        self.whole().is_some_and(|whole| whole.can_edit_notes && !whole.told && !whole.partial)
    }

    /// Writes one of the item's notes again in its place: its words in a box of their own.
    pub fn edit_note(&mut self, note: &str, cx: &mut Context<Self>) {
        // (The page made for this item first, so it isn't made again over the note's box.)
        self.fill_page(cx);
        if !self.notes_editable() || self.page.note_saving { return; }
        let Some(text) = self.whole().and_then(|whole| whole.notes.iter().find(|each| each.id == note)).map(|each| each.text.clone()) else { return };
        let client = self.client.clone();
        let composer = cx.new(|cx| Composer::item_comment(client, 2, "Write the comment…", cx));
        composer.update(cx, |composer, cx| composer.field().update(cx, |field, cx| field.set_text(text, cx)));
        on_escape(&composer, cx, |this, cx| this.cancel_note(cx));
        self.wants_focus = Some(composer.read(cx).field().focus_handle(cx));
        self.page.note_editing = Some((note.to_owned(), composer));
        cx.notify();
    }

    /// Leaves the note as it was.
    pub fn cancel_note(&mut self, cx: &mut Context<Self>) {
        if self.page.note_saving { return; }
        self.page.note_editing = None;
        self.wants_focus = Some(self.focus.clone());
        cx.notify();
    }

    /// Saves the note as written, its box staying until the item's box answers.
    pub fn save_note(&mut self, cx: &mut Context<Self>) {
        if self.page.note_saving { return; }
        let Some((note, composer)) = self.page.note_editing.clone() else { return };
        let Some(whole) = self.whole().cloned() else { return };
        let text = composer.read(cx).field().read(cx).text().trim().to_owned();
        let before = whole.notes.iter().find(|each| each.id == note).map(|each| each.text.trim().to_owned());
        if before.as_deref() == Some(text.as_str()) {
            return self.cancel_note(cx);
        }
        // (Empty too: whether a comment may say nothing is the box's to say.)
        self.page.note_saving = true;
        self.problem = None;
        let id = whole.item.id.clone();
        let (asked, said_now) = ((id.clone(), note.clone()), text.clone());
        self.run(
            format!("note-{note}"),
            move |client| client.edit_work_note(&id, &note, &text),
            move |this, answer, cx| {
                // (Another item opened meanwhile, or the box closed: nothing is said over it.)
                let still = this.page.filled.as_deref() == Some(asked.0.as_str()) && this.page.note_editing.as_ref().is_some_and(|(id, _)| *id == asked.1);
                if still {
                    this.page.note_saving = false;
                }
                match answer {
                    Ok(item) => {
                        // What the box took, drawn at once; the item is read again whole.
                        this.note_changed(&asked.0, &asked.1, Some(&said_now));
                        if still {
                            this.page.note_editing = None;
                            this.wants_focus = Some(this.focus.clone());
                        }
                        this.took(item, cx);
                    }
                    Err(error) if still => {
                        this.problem = Some(said(&error));
                        // (Gone or changed meanwhile, as it may be: read again.)
                        this.read_newest(cx);
                    }
                    Err(_) => {}
                }
            },
            cx,
        );
    }

    /// A comment's change the box took, drawn on the item as read until it's read again: its
    /// words (`text`), or, deleted, gone.
    pub(super) fn note_changed(&mut self, item: &str, note: &str, text: Option<&str>) {
        let Reading::Ready(whole) = &mut self.whole else { return };
        if whole.item.id != item { return; }
        match text {
            Some(text) => {
                if let Some(each) = whole.notes.iter_mut().find(|each| each.id == note) {
                    each.text = text.to_owned();
                }
            }
            None => whole.notes.retain(|each| each.id != note),
        }
    }

    fn comment_box(&mut self, reply: Option<String>, attach: bool, cx: &mut Context<Self>) -> Entity<Composer> {
        let client = self.client.clone();
        let made = |lines, words: &'static str, cx: &mut Context<Self>| {
            let composer = cx.new(|cx| Composer::item_comment(client.clone(), lines, words, cx));
            composer.update(cx, |composer, cx| composer.set_attaching(attach, cx));
            composer
        };
        match reply {
            Some(key) => {
                if let Some(composer) = self.page.replies.get(&key) { return composer.clone(); }
                let composer = made(1, "Leave a reply…", cx);
                let of = key.clone();
                on_escape(&composer, cx, move |this, cx| this.close_reply(&of, cx));
                self.page.replies.insert(key, composer.clone());
                composer
            }
            None => {
                if let Some(composer) = &self.page.comment { return composer.clone(); }
                let composer = made(2, "Leave a comment…", cx);
                self.page.comment = Some(composer.clone());
                composer
            }
        }
    }

    // MARK: Drawing

    /// The page: its head, then its columns.
    pub(super) fn item_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Shown::Item(id) = self.shown.clone() else { return div().into_any_element() };
        self.fill_page(cx);
        self.keep_ages(cx);
        let Some(item) = self.item(&id).cloned() else {
            let (key, words) = match (&self.whole, &self.said) {
                (Reading::Failed(why), _) => ("item-failed", format!("The item couldn’t be read: {why}")),
                (Reading::NotYet, _) | (_, Reading::NotYet) => ("item-loading", "Loading…".to_owned()),
                _ => ("item-gone", "This item isn’t in the Work Queue any more.".to_owned()),
            };
            let note: AnyElement = match key {
                "item-loading" => LoadingLabel::new(key, words).into_any_element(),
                "item-failed" => kuvo_ui::CouldntLoad::new(key, words).line().on_retry(cx.listener(|this, _, _, cx| this.read(cx))).into_any_element(),
                _ => kuvo_ui::Empty::new(key, words).line().into_any_element(),
            };
            return div().size_full().flex().flex_col().child(self.page_bar(None, cx)).child(div().px(space::S8).child(note)).into_any_element();
        };
        let wide = f32::from(self.page_width()) >= TWO_COLUMNS;
        let mut side = Some(self.side(&item, cx));
        let under = if wide { None } else { side.take() };
        let main = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(self.title_block(&item, cx))
            .child(self.body_block(&item, window, cx))
            .children(under.map(|side| div().pt(space::S2).child(side)))
            .child(self.sub_items(cx))
            .child(kuvo_ui::Divider::horizontal().mt(space::S2))
            .child(self.activity_block(&item, cx));
        let actions = self.page_actions(&item, cx);
        let bar = self.page_bar(Some(&item), cx);
        let scroll = div()
            .id("item-page-scroll")
            .debug_selector(|| "item-page-scroll".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .child(div().w_full().px(space::S6).pt(space::S3).flex().justify_end().child(actions))
            .child(
                div().w_full().flex().justify_center().px(space::S8).pb(space::S10).child(
                    div().w_full().max_w(px(1120.)).flex().gap(space::S10).items_start()
                        .child(main)
                        .children(side.map(|side| div().w(px(260.)).flex_none().pt(COLUMNS_TOP).child(side))),
                ),
            );
        // The bar stays where it is; only what's under it scrolls.
        div()
            .id("item-page-body")
            .key_context("QueueItemPage")
            .on_action(cx.listener(|this, _: &NextItem, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousItem, _, cx| this.step(-1, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                // ⌘↩ saves the field being written, as leaving it does.
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) && this.page.writing.is_some() {
                    window.focus(&this.focus, cx);
                    this.follow_writing(window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(scroll)
            .into_any_element()
    }

    /// The slim bar pinned over the page: its number, its ••• menu, and its place in the list it was
    /// opened from, with Down and Up. (The way back to that list is the title bar's; to a draft it's
    /// looked at over, here.)
    fn page_bar(&mut self, item: Option<&Item>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let back = self.return_to_draft.is_some().then(|| div()
            .id("item-back")
            .debug_selector(|| "item-back".into())
            .flex_none()
            .px(space::S1)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .text_color(c.text_muted)
            .on_click(cx.listener(|this, _, _, cx| this.act(Act::Back, cx)))
            .child("Back to draft"));
        // (Its number: its title is right under it. One still waiting for its number is named.)
        let here = item.map(|item| div().debug_selector(|| "item-crumb".into()).min_w_0().truncate().text_color(c.text).child(item.label().unwrap_or_else(|| item.title.clone())));
        let more = item.and_then(|item| self.item_more(item, cx));
        let place = self.place();
        let nav = place.map(|(at, count)| {
            let selector = format!("item-place-{at}-of-{count}");
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S1)
                .child(div().debug_selector(move || selector).pr(space::S1).text_color(c.text_muted).child(format!("{at} / {count}")))
                .child(div().debug_selector(|| "item-next".into()).child(Button::icon_only("item-next", IconName::ArrowDown, "Next item").ghost().size(ButtonSize::Small).tooltip_keys("↓").disabled(at >= count).on_click(cx.listener(|this, _, _, cx| this.step(1, cx)))))
                .child(div().debug_selector(|| "item-previous".into()).child(Button::icon_only("item-previous", IconName::ArrowUp, "Previous item").ghost().size(ButtonSize::Small).tooltip_keys("↑").disabled(at <= 1).on_click(cx.listener(|this, _, _, cx| this.step(-1, cx)))))
        });
        div()
            .debug_selector(|| "item-bar".into())
            .w_full()
            .flex_none()
            .h(px(48.))
            .px(space::S6)
            .flex()
            .items_center()
            .gap(space::S2)
            .border_b_1()
            .border_color(c.border)
            .bg(c.sidebar)
            .text_ui(TypeSize::Small)
            .map(|bar| match back {
                Some(back) => bar.child(back).when(here.is_some(), |bar| bar.child(kuvo_ui::OpensMark::new())),
                None => bar,
            })
            .children(here)
            .children(more)
            .child(div().flex_1())
            .children(nav)
            .into_any_element()
    }

    /// An item's ••• in the bar: closing it as the box's other closed statuses, and deleting it.
    fn item_more(&mut self, item: &Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        let busy = self.busy.contains(&item.id);
        let mut closing = if item.can.close { self.closing("") } else { Vec::new() };
        if !closing.is_empty() { closing.remove(0); }
        let status = |id: &str| Act::Set { item: item.id.clone(), change: Box::new(ItemChange { status: Some(id.to_owned()), ..ItemChange::default() }) };
        let mut more = Vec::new();
        for (id, name) in closing.into_iter().filter(|(id, _)| *id != item.status) {
            more.push(super::page::MenuItemSpec::Entry { label: format!("Mark {name}"), icon: Some(IconName::Close), checked: false, danger: false, act: status(&id) });
        }
        if item.can.delete {
            if !more.is_empty() { more.push(super::page::MenuItemSpec::Separator); }
            more.push(super::page::MenuItemSpec::Entry { label: "Delete".into(), icon: Some(IconName::Trash), checked: false, danger: true, act: Act::Delete(item.id.clone()) });
        }
        if more.is_empty() { return None; }
        let ghost = |id: &'static str| Button::icon_only(id, IconName::More, "More").ghost().size(ButtonSize::Small);
        // (While a change to it is on its way, its menu waits: no delete over a change.)
        Some(if busy {
            div().debug_selector(|| "item-more-off".into()).opacity(0.4).child(ghost("item-more-off").disabled(true)).into_any_element()
        } else {
            let this = cx.entity().downgrade();
            super::page::menu_of("item-more-popover".into(), div().debug_selector(|| "item-more".into()).child(ghost("item-more")), more, this, 200.).into_any_element()
        })
    }

    fn page_actions(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let busy = self.busy.contains(&item.id);
        let round = |id: &'static str, icon: IconName, label: &'static str| {
            Button::icon_only(id, icon, label).style(ButtonStyle::Secondary).pill().size(ButtonSize::Medium).tooltip(label)
        };
        let link = crate::notifications::Open::item_link(&item.id);
        let number = item.label();
        let state: Option<AnyElement> = if busy {
            Some(div().flex().items_center().gap(space::S1_5).child(spinner("head-busy", IconSize::Nav, c.text_muted)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Saving…")).into_any_element())
        } else if item.at_work() {
            let progress = item.progress.as_ref().and_then(|progress| progress.note.clone()).filter(|note| !note.trim().is_empty());
            Some(div().id("item-state").debug_selector(|| "item-state".into()).flex().items_center().gap(space::S1_5)
                .child(Dot::AtWork.row(cx))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(Dot::AtWork.words()))
                .when_some(progress, |d, progress| d.tooltip(move |_, cx| Tooltip::new(progress.clone()).build(cx)))
                .into_any_element())
        } else {
            None
        };
        // The box's main button (Mark Done), as it says it (#5622); the rest are in the menu.
        let finish = self.whole().and_then(|whole| whole.finish.clone()).map(|finish| (finish.status, finish.title));
        let status = |id: &str| Act::Set { item: item.id.clone(), change: Box::new(ItemChange { status: Some(id.to_owned()), ..ItemChange::default() }) };
        div()
            .debug_selector(|| "item-head".into())
            .flex()
            .items_center()
            .gap(space::S2)
            .children(state)
            .child(div().debug_selector(|| "item-copy-link".into()).child(round("item-copy-link", IconName::Link, "Copy link").on_click(move |_, _, cx| kuvo_ui::selection::copy_to_clipboard(link.clone(), cx))))
            .children(number.map(|number| div().debug_selector(|| "item-copy-id".into()).child(round("item-copy-id", IconName::Copy, "Copy ID").on_click(move |_, _, cx| kuvo_ui::selection::copy_to_clipboard(number.clone(), cx)))))
            .when_some(finish, |d, (id, title)| {
                let finish = status(&id);
                d.child(div().debug_selector(|| "item-finish".into()).child(Button::new("item-finish", title).icon(IconName::Check).pill().size(ButtonSize::Medium).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.act(finish.clone(), cx)))))
            })
            .into_any_element()
    }

    /// Its title (written in place where the box says it may be), and why something can't be
    /// done, in one line, where the box says so. Its number is in the bar above, not here.
    fn title_block(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let can_edit = self.whole().is_some_and(writable) && self.return_to_draft.is_none();
        let Some(words) = self.pages.get(&item.id) else { return div().into_any_element() };
        let (field, meanwhile) = (words.title.clone(), words.meanwhile(Spot::Title));
        field.update(cx, |field, cx| field.set_disabled(!can_edit, cx));
        let mut lines: Vec<AnyElement> = Vec::new();
        for (key, icon, words) in self.page_lines(item) {
            let action = match key {
                "item-deleted" if item.can.restore => {
                    let id = item.id.clone();
                    Some(Button::new("item-restore", "Restore").size(ButtonSize::Small)
                        .on_click(cx.listener(move |this, _, _, cx| this.act(Act::Restore(id.clone()), cx))))
                }
                "item-why" => Some(Button::new("item-why-retry", "Try Again").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.read(cx)))),
                _ => None,
            };
            lines.push(self.quiet_line(key, icon, words, action, cx));
        }
        if meanwhile && can_edit {
            lines.push(self.meanwhile_line(Spot::Title, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .pt(COLUMNS_TOP)
            .child(
                div()
                    .debug_selector(|| "item-title".into())
                    .when(item.struck, |d| d.line_through().opacity(0.7))
                    .child(field),
            )
            .children(lines)
            .into_any_element()
    }

/// Why something can't be done to it, in one line each, in the box's words: it's deleted, on its
    /// way elsewhere, or anything else the box says (its computer isn't answering).
    pub fn page_lines(&self, item: &Item) -> Vec<(&'static str, IconName, String)> {
        let why = item.can.why.clone().filter(|why| !why.trim().is_empty()).or_else(|| match &self.page.file_refresh {
            FileRefresh::Failed(why) => Some(why.clone()),
            _ => None,
        });
        if let Some(removed) = &item.removed {
            let why = why.unwrap_or_else(|| "It’s kept a while, to bring back.".into());
            return vec![("item-deleted", IconName::Trash, match &removed.at_words { Some(when) => format!("Deleted {when}. {why}"), None => format!("Deleted. {why}") })];
        }
        if let Some(handing) = &item.handing {
            return vec![("item-handing", IconName::Clock, why.unwrap_or_else(|| format!("On its way to {}.", handing.name)))];
        }
        let waiting = item.waiting_for.as_ref().map(|main| ("item-waiting", IconName::Clock, format!("Waiting for {main}")));
        waiting.into_iter().chain(why.map(|why| ("item-why", IconName::Info, why))).collect()
    }

    /// The words of one of the page's lines, by its key, as drawn.
    pub fn page_line(&self, key: &str) -> Option<String> {
        let Shown::Item(id) = &self.shown else { return None };
        self.page_lines(self.item(id)?).into_iter().find(|(each, ..)| *each == key).map(|(.., words)| words)
    }

    fn quiet_line(&self, key: &'static str, icon: IconName, words: String, act: Option<Button>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .debug_selector(move || key.to_owned())
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(Icon::new(icon).color(c.text_faint))
            .child(div().flex_1().min_w_0().child(words))
            .children(act)
            .into_any_element()
    }

    fn meanwhile_line(&self, spot: Spot, cx: &mut Context<Self>) -> AnyElement {
        let save = Button::new(match spot { Spot::Title => "item-save-title-anyway", Spot::Body => "item-save-anyway" }, "Save Mine").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.save_anyway(spot, cx)));
        self.quiet_line("item-meanwhile", IconName::Info, "It was changed meanwhile, so this wasn’t saved. What you wrote is kept here.".into(), Some(save), cx)
    }

    /// Its description: what it says, a press away from being written in place; a quiet
    /// placeholder of its own height while it's still being read, never nothing.
    fn body_block(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let whole = self.whole().cloned();
        let loading = match &whole {
            None => !matches!(self.whole, Reading::Failed(_)),
            Some(whole) => whole.partial || matches!(self.page.file_refresh, FileRefresh::Reading),
        };
        if loading {
            return div().debug_selector(|| "item-body-loading".into()).min_h(px(72.)).child(LoadingLabel::new("item-body-loading-label", "Loading…").compact()).into_any_element();
        }
        let Some(whole) = whole else {
            let why = match &self.whole { Reading::Failed(why) => why.clone(), _ => String::new() };
            return kuvo_ui::CouldntLoad::new("item-failed", format!("The rest of it couldn’t be read: {why}")).line().on_retry(cx.listener(|this, _, _, cx| this.read(cx))).into_any_element();
        };
        if whole.told {
            // (Its computer isn't answering: why is said once, under its title.)
            return div().into_any_element();
        }
        let Some((composer, editing_body, meanwhile, saving)) = self.pages.get(&item.id).map(|words| (words.composer.clone(), words.editing_body, words.meanwhile(Spot::Body), words.saving(Spot::Body))) else { return div().into_any_element() };
        // (Its own save on its way: it waits, shown as saved. The title's doesn't hold it up.)
        let can_edit = whole.item.can.edit && self.return_to_draft.is_none() && !saving && matches!(self.page.file_refresh, FileRefresh::Current);
        let editing = editing_body && can_edit;
        let block = if editing {
            let extras = self.decorate_editor(false, false, true, cx);
            let pick = composer.clone();
            div().debug_selector(|| "item-body-editor".into()).flex().flex_col().gap(space::S2)
                .child(composer.clone())
                .when(!extras.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(extras)))
                .when(composer.read(cx).item_attaching(), |d| d.child(div().flex().child(
                    Button::new("item-body-attach", "Attach").icon(IconName::Paperclip).ghost().size(ButtonSize::Small)
                        .on_click(move |_, _, cx| pick.update(cx, |composer, cx| composer.pick_files(cx))))))
                .into_any_element()
        } else if whole.body.trim().is_empty() && matches!(self.page.file_refresh, FileRefresh::Failed(_)) {
            // The title's retry line says why the new description isn't available.
            div().into_any_element()
        } else if whole.body.trim().is_empty() {
            div().id("item-no-body").debug_selector(|| "item-no-body".into()).min_h(px(28.)).text_ui(TypeSize::Body).text_color(c.text_faint)
                .when(can_edit, |d| d.cursor_text().on_click(cx.listener(|this, _, _, cx| this.write_body(cx))))
                .child(if can_edit { "Add a description…" } else { "No description." })
                .into_any_element()
        } else {
            div().id("item-body").debug_selector(|| "item-body".into()).rounded(radius::NAV)
                .when(can_edit, |d| d.cursor_text().on_click(cx.listener(|this, _, _, cx| this.write_body(cx))))
                .child(self.item_description(&whole.body, cx))
                .into_any_element()
        };
        let _ = window;
        let files = self.loose_files(&whole, cx);
        let links = whole.links.iter().map(|link| self.link_line(link, cx)).collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(block)
            .when(meanwhile && whole.item.can.edit, |d| d.child(self.meanwhile_line(Spot::Body, cx)))
            .when(!files.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(files)))
            .when(!links.is_empty(), |d| d.child(div().flex().flex_col().children(links)))
            .into_any_element()
    }

    /// The files kept with it that its description doesn't show.
    fn loose_files(&mut self, whole: &Whole, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kept = attachments::kept(whole);
        let mut texts = vec![whole.body.as_str()];
        texts.extend(whole.notes.iter().map(|note| note.text.as_str()));
        let placed: std::collections::HashSet<String> = texts.iter().flat_map(|text| attachments::anchors(text, &kept)).filter_map(|(_, url)| attachments::resolve(&url, &kept).map(|file| file.name.clone())).collect();
        let loose: Vec<_> = kept.into_iter().filter(|file| !placed.contains(&file.name)).collect();
        let cards = self.attachment_cards(cx);
        loose.iter().map(|file| {
            self.load_attachment(file, false, cx);
            let selector = format!("item-file-{}", file.name);
            div().debug_selector(move || selector).child(cards.draw(file, 240., 160., None, cx)).into_any_element()
        }).collect()
    }

    fn link_line(&self, link: &kuvo_box::work_queue::Link, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let url = link.url.clone();
        let opens = kuvo_ui::markdown::opens(&url);
        let icon = if link.kind.as_deref() == Some("github-pr") { IconName::Branch } else { IconName::Link };
        let selector = format!("item-link-{url}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S2)
            .h(px(28.))
            .px(space::S1)
            .rounded(radius::NAV)
            .text_ui(TypeSize::Small)
            .when(opens, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.act(Act::Link(url.clone()), cx))))
            .child(Icon::new(icon).color(c.icon))
            .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(link.title.clone().filter(|title| !title.trim().is_empty()).unwrap_or_else(|| link.url.clone())))
            .into_any_element()
    }

    /// Its sub-items, with how many are done, and a + to add one.
    fn sub_items(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(whole) = self.whole().cloned() else { return div().into_any_element() };
        if whole.told { return div().into_any_element(); }
        let done = self.closing("").into_iter().next().map(|(id, _)| id);
        let children: Vec<_> = whole.relations.iter().filter(|relation| relation.kind == "parent-of").cloned().collect();
        let status = |id: &str| self.queue().and_then(|said| said.items.iter().find(|each| each.id == id)).map(|each| each.status.clone()).unwrap_or_default();
        let finished = children.iter().filter(|child| Some(status(&child.id)) == done).count();
        if children.is_empty() && !whole.can_link_items { return div().into_any_element(); }
        let rows = children.iter().enumerate().map(|(at, child)| {
            let (open, status) = (child.id.clone(), status(&child.id));
            let selector = format!("sub-item-{}", child.id);
            // (Its mark, then its number, where a row's icon is.)
            let leading = div().flex().items_center().gap(space::S2)
                .child(status_mark(&status, cx))
                .children(child.number.map(|number| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("#{number}"))));
            let row = NavRow::new(("sub-item", at), child.title.clone())
                .leading(leading)
                .on_click(cx.listener(move |this, _, _, cx| this.open_reference(open.clone(), cx)));
            div().debug_selector(move || selector).child(row)
        });
        // (Found by how many are done, for tests: "sub-items-1-of-2".)
        let heading = if children.is_empty() {
            ListHeader::new("sub-items-heading", "Sub-items")
        } else {
            ListHeader::new("sub-items-heading", "Sub-items").selector(format!("sub-items-{finished}-of-{}", children.len())).count(format!("{finished}/{}", children.len()))
        };
        let heading = heading.when(whole.can_link_items, |heading| heading.end_slot(div().debug_selector(|| "sub-item-add".into()).child(
            Button::icon_only("sub-item-add", IconName::Plus, "Add sub-item").style(ButtonStyle::Secondary).pill().size(ButtonSize::Small).tooltip("Add sub-item")
                .on_click(cx.listener(|this, _, _, cx| this.show_relation_picker_as("parent-of", cx))))));
        div()
            .debug_selector(|| "sub-items".into())
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .child(heading)
            .children(rows)
            .into_any_element()
    }

    // MARK: Activity

    fn activity_block(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(whole) = self.whole().cloned().filter(|whole| !whole.partial) else {
            return div().debug_selector(|| "item-activity-loading".into()).min_h(px(120.))
                .child(ListHeader::new("item-activity-heading", "Activity"))
                .child(LoadingLabel::new("item-activity-loading-label", "Loading…").compact())
                .into_any_element();
        };
        let entries = self.activity();
        let attach = whole.item.can.attach;
        let can_comment = whole.item.can.edit && !whole.told && item.removed.is_none();
        let mut drawn = Vec::new();
        let mut run: Vec<AnyElement> = Vec::new();
        let flush = |run: &mut Vec<AnyElement>, drawn: &mut Vec<AnyElement>| {
            if !run.is_empty() {
                drawn.push(div().flex().flex_col().gap(space::S2).py(space::S1).children(std::mem::take(run)).into_any_element());
            }
        };
        for (ix, entry) in entries.into_iter().enumerate() {
            match entry {
                Entry::Happened { words, when, .. } => {
                    let selector = format!("activity-{ix}");
                    run.push(div().debug_selector(move || selector).flex().items_center().gap(space::S2).pl(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted)
                        .child(kuvo_ui::StatusDot::new(c.border_strong).size(kuvo_ui::DotSize::Small))
                        .child(div().flex_1().min_w_0().child(when.map_or_else(|| words.clone(), |when| format!("{words} · {when}")))).into_any_element());
                }
                Entry::Comment { ix, note, replies } => {
                    flush(&mut run, &mut drawn);
                    let card = self.comment_card(ix, &note, &replies, can_comment, attach, cx);
                    drawn.push(card);
                }
            }
        }
        flush(&mut run, &mut drawn);
        let composer = can_comment.then(|| {
            let composer = self.comment_box(None, attach, cx);
            self.composer_card("comment", composer, None, cx)
        });
        div()
            .debug_selector(|| "item-activity".into())
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(ListHeader::new("item-activity-heading", "Activity"))
            .children(drawn)
            .children(composer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn comment_card(&mut self, ix: usize, note: &Note, replies: &[Note], can_reply: bool, attach: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let editable = self.notes_editable();
        let said = |this: &mut QueueView, key: String, note: &Note, cx: &mut Context<QueueView>| {
            // (Yours has no mark, as your messages in a chat have none: a face says a bot or a session wrote it.)
            let face = (!note.by.user).then(|| {
                let of = note.by.session.as_deref().and_then(|session| this.session_of(session, cx));
                session_of_mark(&key, of.as_ref(), &who(&note.by), NOTE_FACE, cx)
            });
            let name = format!("{key}-name");
            let editing = this.page.note_editing.as_ref().filter(|(id, _)| note.id == *id).map(|(_, composer)| composer.clone());
            let body = match editing.clone() {
                Some(composer) => this.note_editor(composer, cx),
                None => this.note_text(&key, note, cx),
            };
            // Edit and Delete on the pointer, as the page's other rows show theirs: you may change
            // any note, as the box says.
            let actions = (editable && editing.is_none()).then(|| {
                let id = note.id.clone();
                let group = SharedString::from(format!("note-{id}"));
                let (edit, delete) = (Act::EditNote(id.clone()), Act::DeleteNote(id.clone()));
                (group.clone(), div().flex().flex_none().items_center().gap(space::S0_5).invisible().group_hover(group, |style| style.visible())
                    .child(div().debug_selector({ let id = id.clone(); move || format!("note-edit-{id}") }).child(Button::icon_only(SharedString::from(format!("note-edit-{id}")), IconName::Pencil, "Edit").ghost().size(ButtonSize::Small).tooltip("Edit")
                        .on_click(cx.listener(move |this, _, _, cx| this.act(edit.clone(), cx)))))
                    .child(div().debug_selector({ let id = id.clone(); move || format!("note-delete-{id}") }).child(Button::icon_only(SharedString::from(format!("note-delete-{id}")), IconName::Trash, "Delete…").ghost().size(ButtonSize::Small).tooltip("Delete…")
                        .on_click(cx.listener(move |this, _, _, cx| this.act(delete.clone(), cx))))))
            });
            let group = actions.as_ref().map(|(group, _)| group.clone());
            let part = div()
                .debug_selector(move || key)
                .when_some(group, |d, group| d.group(group))
                .flex()
                .flex_col()
                .gap(space::S1)
                .px(space::S4)
                .py(space::S3)
                .child(div().flex().items_center().gap(space::S2).min_h(px(24.))
                    .child(div().min_w_0().flex().items_center().gap(space::S1_5)
                        .children(face)
                        .child(div().debug_selector(move || name).min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(who(&note.by))))
                    .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(note.at_words.clone().unwrap_or_default()))
                    .child(div().flex_1())
                    .children(actions.map(|(_, actions)| actions)))
                .child(body);
            #[cfg(feature = "shots")]
            let part = super::preview::ShotHoverPoint::capture(super::ShotHoverTarget::Note(note.number), div().child(part));
            part.into_any_element()
        };
        let mut parts = vec![said(self, format!("item-note-{ix}"), note, cx)];
        for (at, reply) in replies.iter().enumerate() {
            parts.push(said(self, format!("item-note-{ix}-reply-{at}"), reply, cx));
        }
        let key = note.at.to_string();
        // (A reply whose comment was deleted stands alone: it can't be answered.)
        let reply_box = (can_reply && note.reply_to.is_none()).then(|| {
            if self.page.replying.contains(&key) {
                let composer = self.comment_box(Some(key.clone()), attach, cx);
                return self.composer_card(&format!("reply-{ix}"), composer, Some(key), cx);
            }
            // (Set back by the button's own side, so its word starts where the comment's do.)
            let (selector, act) = (format!("reply-{ix}-open"), Act::Reply(key));
            div().flex().px(space::S4 - space::S2).pb(space::S2)
                .child(div().debug_selector({ let selector = selector.clone(); move || selector }).child(
                    Button::new(SharedString::from(selector), "Reply").ghost().quiet().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)))))
                .into_any_element()
        });
        Card::new().flush_with_inset(space::S4).selector(format!("item-comment-{ix}")).children(parts).children(reply_box).into_any_element()
    }

    /// A note written again in its place: its box, then Cancel and Save (⌘↵; Escape leaves it).
    fn note_editor(&mut self, composer: Entity<Composer>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let saving = self.page.note_saving;
        div()
            .debug_selector(|| "note-editing".into())
            .flex()
            .flex_col()
            .gap(space::S2)
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                    this.save_note(cx);
                    cx.stop_propagation();
                }
            }))
            // (Framed as the page's comment box is: it's a field now.)
            .child(div().px(space::S3).py(space::S2).rounded(radius::POPOVER).bg(c.card).border_1().border_color(c.border).child(composer))
            .child(div().flex().justify_end().gap(space::S2)
                .child(div().debug_selector(|| "note-cancel".into()).child(Button::new("note-cancel", "Cancel").ghost().size(ButtonSize::Small).disabled(saving).on_click(cx.listener(|this, _, _, cx| this.cancel_note(cx)))))
                .child(div().debug_selector(|| "note-save".into()).child(Button::new("note-save", "Save").primary().size(ButtonSize::Small).shortcut("⌘↵").loading(saving).on_click(cx.listener(|this, _, _, cx| this.save_note(cx))))))
            .into_any_element()
    }

    /// A comment's words, with its pictures drawn where they're named.
    fn note_text(&mut self, key: &str, note: &Note, cx: &mut Context<Self>) -> AnyElement {
        let files = self.whole().map(attachments::kept).unwrap_or_default();
        for (_, url) in attachments::anchors(&note.text, &files) {
            if let Some(file) = attachments::resolve(&url, &files) { self.load_attachment(file, false, cx); }
        }
        let cards = self.attachment_cards(cx);
        let width = (f32::from(self.viewport.width) - 520.).clamp(160., 560.);
        self.item_reference_markdown(SharedString::from(key.to_owned()), &note.text, &note.mentions, &files, cx)
            .pictures(std::rc::Rc::new(move |url, alt, cx| match attachments::resolve(url, &files) {
                Some(file) if file.image => cards.draw(file, width, 360., None, cx),
                Some(_) => div().into_any_element(),
                None if url.starts_with("kuvo-attachment:") => attachments::unavailable(cx),
                None => div().child(alt.to_owned()).into_any_element(),
            }))
            .into_any_element()
    }

    /// A box to write a comment or a reply in, with its files and a send button.
    fn composer_card(&mut self, key: &str, composer: Entity<Composer>, reply: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let sending_key = reply.clone().unwrap_or_else(|| "comment".into());
        let sending = self.page.filled.as_ref().is_some_and(|item| self.comment_going(item, &sending_key));
        let attaching = composer.read(cx).item_attaching();
        let files = composer.update(cx, |composer, cx| composer.attachments(cx));
        let (pick, send) = (composer.clone(), reply.clone());
        let top = reply.is_none();
        let selector = format!("{key}-box");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap(space::S2)
            .px(space::S4)
            .py(space::S3)
            .when(top, |d| d.rounded(radius::POPOVER).bg(c.card).border_1().border_color(c.border))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                    this.send_comment(reply.clone(), cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().flex().items_end().gap(space::S2)
                .child(div().flex_1().min_w_0().child(composer.clone()))
                .when(attaching, |d| d.child(Button::icon_only(SharedString::from(format!("{key}-attach")), IconName::Paperclip, "Attach files").ghost().size(ButtonSize::Small)
                    .on_click(move |_, _, cx| pick.update(cx, |composer, cx| composer.pick_files(cx)))))
                .child(div().debug_selector({ let key = key.to_owned(); move || format!("{key}-send") }).child(
                    Button::icon_only(SharedString::from(format!("{key}-send")), IconName::ArrowUp, "Send").style(ButtonStyle::Secondary).pill().size(ButtonSize::Small).tooltip_keys("⌘↵").loading(sending)
                        .on_click(cx.listener(move |this, _, _, cx| this.send_comment(send.clone(), cx))))))
            .children(files)
            .into_any_element()
    }

    // MARK: The column beside it

    fn side(&mut self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let heading = |words: &'static str| div().pb(space::S1).text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(words);
        let target = Target::Item(item.id.clone());
        let chips = self.chips(target.clone(), false, cx);
        let labels: Vec<_> = item.labels.iter().filter_map(|label| self.label(label).cloned()).collect();
        let can_set = item.can.set;
        let label_rows = labels.iter().map(|label| {
            let selector = format!("item-label-{}", label.id);
            div().debug_selector(move || selector).child(label_chip(&label.name, &label.color)).into_any_element()
        }).collect::<Vec<_>>();
        let add_label = can_set.then(|| {
            let act = Act::Pick { target: target.clone(), field: Field::Labels };
            let open = self.picker.as_ref().is_some_and(|picker| picker.target == target && picker.field == Field::Labels);
            let menu = open.then(|| kuvo_ui::anchor::Popover::new("side-labels-menu", kuvo_ui::anchor::Placement::below(), self.picker_view(cx)).priority(2));
            let row = NavRow::new("side-labels", if labels.is_empty() { "Add label" } else { "Change labels" }).icon(IconName::Plus).muted(true)
                .on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)));
            div().relative().child(div().debug_selector(|| "side-labels".into()).child(row)).children(menu)
        });
        let related = self.related(cx);
        let sessions: Vec<_> = item.sessions.iter().map(|session| {
            let id = session.session.clone();
            let title = Some(session.title.clone()).filter(|title| !title.trim().is_empty()).unwrap_or_else(|| "New Session".into());
            let selector = format!("item-session-{id}");
            // (Whose it is where a session's row has its agent, and at its end that it's at work.)
            let of = self.session_of(&id, cx).unwrap_or(SessionOf::Agent(None));
            let mut row = NavRow::new(SharedString::from(selector.clone()), title.clone()).leading(session_of_mark(&selector, Some(&of), &title, crate::dots::SLOT, cx));
            if session.working {
                row = row.trailing(Dot::AtWork.mark(format!("session-working-{id}"), None, cx));
            }
            let row = row
                .on_click(cx.listener(move |this, _, _, cx| this.act(Act::Session(id.clone()), cx)));
            div().debug_selector(move || selector).w_full().min_w_0().child(row).into_any_element()
        }).collect();
        // (Everything in it stays inside its width: a long title ends in "…".)
        div()
            .debug_selector(|| "item-side".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S6)
            .child(div().flex().flex_col().child(heading("Properties").debug_selector(|| "item-properties".into())).child(chips))
            .when(!labels.is_empty() || can_set, |d| d.child(div().flex().flex_col().gap(space::S1).child(heading("Labels")).child(div().flex().flex_wrap().gap(space::S1).children(label_rows)).children(add_label)))
            .children(related)
            .when(!sessions.is_empty(), |d| d.child(div().debug_selector(|| "item-sessions".into()).flex().flex_col().child(heading("Sessions")).children(sessions)))
            .into_any_element()
    }

    /// Its related items, as the box lists them (each once), with a + to link one and an × to
    /// take a link off. Its sub-items have a heading of their own, so none of them is here.
    fn related(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let whole = self.whole()?.clone();
        if whole.told { return None; }
        let shown: Vec<_> = whole.relations.iter().filter(|relation| relation.kind != "parent-of").cloned().collect();
        if shown.is_empty() && !whole.can_link_items { return None; }
        let queue = self.queue().cloned().map(std::rc::Rc::new);
        let rows: Vec<AnyElement> = shown.iter().enumerate().map(|(at, relation)| {
            let (open, remove) = (relation.id.clone(), relation.id.clone());
            let reference = queue.as_ref().and_then(|queue| queue.items.iter().find(|each| each.id == relation.id).map(|each| super::preview::Reference::new(each.clone(), queue.clone(), self.client.clone(), self.live)));
            let manual = !matches!(relation.kind.as_str(), "mentions" | "mentioned-in");
            let status = self.queue().and_then(|said| said.items.iter().find(|each| each.id == relation.id)).map(|each| each.status.clone()).unwrap_or_default();
            let group = SharedString::from(format!("related-{at}"));
            let row = div().id(("item-relation-row", at)).debug_selector(move || format!("item-relation-{at}")).group(group.clone())
                .w_full().min_w_0().overflow_hidden()
                .flex().items_center().gap(space::S2).min_h(px(28.)).py(space::S0_5).px(space::S1).rounded(radius::NAV).cursor_pointer().hover(|s| s.bg(c.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.open_reference(open.clone(), cx)))
                .child({
                    // (Which it is and how it's linked, for tests: "item-related-wqi_244-mentions".)
                    let said = format!("item-related-{}-{}", relation.id, relation.kind);
                    div().debug_selector(move || said).flex_none().child(status_mark(&status, cx))
                })
                .child(div().flex_1().min_w_0().overflow_hidden().flex().flex_col()
                    .child(div().debug_selector(move || format!("item-relation-{at}-title")).w_full().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(relation.title.clone()))
                    .child(div().w_full().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(relation_words(&relation.kind))))
                .when(manual && whole.can_link_items, |d| d.child(div().invisible().group_hover(group, |style| style.visible()).child(
                    Button::icon_only(("unlink-item", at), IconName::Close, "Remove link").ghost().size(ButtonSize::Small)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_relation(remove.clone(), None, cx);
                        })))));
            match reference {
                Some(reference) => reference.hover_popover(("item-relation-hover", at), row, true),
                None => row.into_any_element(),
            }
        }).collect();
        Some(div().debug_selector(|| "item-related".into()).w_full().min_w_0().flex().flex_col()
            .child(div().pb(space::S1).flex().items_center().child(div().flex_1().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child("Related"))
                .when(whole.can_link_items, |d| d.child(div().debug_selector(|| "link-item".into()).child(Button::icon_only("link-item", IconName::Plus, "Add a related item").ghost().size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.show_relation_picker_as("related", cx)))))))
            .children(rows)
            .into_any_element())
    }
}
