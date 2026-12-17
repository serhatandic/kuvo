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
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, actions, div,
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
};

use super::marks::{label_chip, status_mark};
use super::{Act, QueueView, Shown, Target, attachments, picker::Field};
use crate::areas::Reading;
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
pub(super) const TWO_COLUMNS: f32 = 980.;

/// Where both columns start under the page's buttons: its title's first line and "Properties" level.
const COLUMNS_TOP: gpui::Pixels = space::S2;

/// The page's rule: unsaved words are never dropped, and never land on another item. A save
/// answer may touch the live fields only for the page visit that sent it; otherwise its words
/// wait in `kept` for their own item's page (or are restored there through `restore_kept`).
///
/// Words of an item's field that couldn't be saved, kept until that item is shown again.
struct KeptField {
    text: String,
    /// Its attached files with their draft keys, for a body.
    files: Vec<(usize, std::path::PathBuf)>,
    /// Refused because the item changed meanwhile.
    meanwhile: bool,
    /// Why it couldn't be saved, said on its own item's page.
    problem: Option<String>,
}

/// The page's own state, beside the title and description fields it shares with New Item.
#[derive(Default)]
pub(super) struct Page {
    /// The list it was opened from, in that list's order: what Up and Down walk.
    pub walk: Vec<String>,
    /// The item the fields were filled for, and which visit of its page this is: a save's answer
    /// touches the live fields only when both still match the visit that sent it.
    pub filled: Option<String>,
    visit: u64,
    /// Which field has the keyboard, and the item as it was when the writing began (`updated.at`).
    pub writing: Option<(Spot, f64)>,
    pub editing_body: bool,
    /// A save refused because the item changed meanwhile: which field's words are kept.
    pub meanwhile: Option<Spot>,
    /// Which field's words are on their way to be saved, or couldn't be: they stay in it.
    pub held: Option<Spot>,
    /// Unsaved words for their own item, kept across page visits until that item is shown again or
    /// the save that carried them succeeds.
    kept: HashMap<(String, Spot), KeptField>,
    pub comment: Option<Entity<Composer>>,
    pub replies: HashMap<String, Entity<Composer>>,
    /// Comments being sent, by their box ("comment", or a reply's key).
    pub sending: Vec<String>,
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

/// A field written in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    Title,
    Body,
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
        self.view().or(self.queue()).map(|said| said.items.iter().filter(|each| each.status == item.status).map(|each| each.id.clone()).collect()).unwrap_or_default()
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

    /// Fills the title and description from the item shown, where they aren't being written.
    pub(super) fn fill_page(&mut self, cx: &mut Context<Self>) {
        let Shown::Item(id) = self.shown.clone() else { return };
        let new = self.page.filled.as_deref() != Some(&id);
        if new {
            // (The last item's next read for its ages isn't this one's.)
            self.leave_live_page(cx);
            let visit = self.page.visit;
            let kept = std::mem::take(&mut self.page.kept);
            self.page = Page { walk: std::mem::take(&mut self.page.walk), filled: Some(id.clone()), visit, comment: self.page.comment.take(), kept, ..Page::default() };
            if let Some(comment) = &self.page.comment {
                comment.update(cx, |composer, cx| {
                    composer.clear_attachments(cx);
                    composer.field().update(cx, |field, cx| field.set_text("", cx));
                });
            }
        }
        // Words that couldn't be saved for this item are put back in its fields, to save again.
        self.restore_kept(&id, cx);
        let title = self.item(&id).map(|item| item.title.clone());
        let writing = self.page.writing.map(|(spot, _)| spot);
        let (meanwhile, held) = (self.page.meanwhile, self.page.held);
        let keeps = |spot: Spot| [writing, meanwhile, held].contains(&Some(spot));
        if let Some(title) = title.filter(|_| !keeps(Spot::Title))
            && self.title.read(cx).text() != title
        {
            self.title.update(cx, |field, cx| field.set_text(title, cx));
        }
        let whole = self.whole().map(|whole| (whole.body.clone(), whole.item.can.attach));
        if let Some((body, attach)) = whole.filter(|_| !keeps(Spot::Body)) {
            if new || !self.page.editing_body {
                self.body_composer.update(cx, |composer, cx| {
                    composer.clear_attachments(cx);
                    composer.set_attaching(attach, cx);
                });
            }
            if self.body.read(cx).text() != body {
                // (Opened to read, from its start: not scrolled to its end.)
                self.body.update(cx, |field, cx| field.set_text_at_start(body, cx));
            }
        }
    }

    /// Keeps words that aren't saved and are on the live page for their own item before the page
    /// moves on. (Unsaved words are never dropped, and never land on another item.)
    fn keep_live_unsaved(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.page.filled.clone() else { return };
        let (meanwhile, held) = (self.page.meanwhile, self.page.held);
        for spot in [Spot::Title, Spot::Body] {
            let refused = meanwhile == Some(spot);
            if !refused && held != Some(spot) {
                continue;
            }
            let text = match spot {
                Spot::Title => self.title.read(cx).text().to_owned(),
                Spot::Body => self.body.read(cx).text().to_owned(),
            };
            let files = match spot {
                Spot::Title => Vec::new(),
                Spot::Body => self.body_composer.read(cx).item_attachments().map(|(key, path)| (key, path.clone())).collect(),
            };
            let problem = if refused { None } else { self.problem.clone() };
            self.page.kept.insert((id.clone(), spot), KeptField { text, files, meanwhile: refused, problem });
        }
    }

    /// Leaves the live item page, whether for the list, New Item or another item: its unsaved
    /// words stay kept for their own item, and the visit changes so a late save answer can't
    /// touch whatever is on screen now.
    pub(super) fn leave_live_page(&mut self, cx: &mut Context<Self>) {
        self.keep_live_unsaved(cx);
        self.page.filled = None;
        self.page.writing = None;
        self.page.editing_body = false;
        self.page.meanwhile = None;
        self.page.held = None;
        self.page.visit = self.page.visit.wrapping_add(1);
        self.tasks.remove("ages");
    }

    /// Puts kept words back in their item's fields, to save again. Once live, the page keeps
    /// them again if it's left before they're saved.
    fn restore_kept(&mut self, id: &str, cx: &mut Context<Self>) {
        for spot in [Spot::Title, Spot::Body] {
            let Some(kept) = self.page.kept.remove(&(id.to_owned(), spot)) else { continue };
            let KeptField { text, files, meanwhile, problem } = kept;
            match spot {
                Spot::Title => {
                    self.title.update(cx, |field, cx| field.set_text(text, cx));
                }
                Spot::Body => {
                    self.body.update(cx, |field, cx| field.set_text_at_start(text, cx));
                    let attach = self.whole().is_some_and(|whole| whole.item.can.attach);
                    let (keys, paths): (Vec<usize>, Vec<std::path::PathBuf>) = files.into_iter().unzip();
                    self.body_composer.update(cx, |composer, cx| {
                        composer.clear_attachments(cx);
                        composer.set_attaching(attach, cx);
                        composer.restore_item_attachments(keys, paths, cx);
                    });
                    self.page.editing_body = true;
                }
            }
            self.page.held = Some(spot);
            if meanwhile {
                self.page.meanwhile = Some(spot);
            }
            if let Some(problem) = problem {
                self.problem = Some(problem);
            }
        }
    }

    /// Whether something on the page is being written, or a change to an item is on its way.
    pub(super) fn being_written(&self) -> bool {
        self.page.writing.is_some() || self.page.editing_body || self.page.meanwhile.is_some() || self.page.held.is_some() || self.page.note_editing.is_some() || !self.busy.is_empty()
    }

    /// Notes which field has the keyboard: one it leaves is saved.
    pub(super) fn follow_writing(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !matches!(self.shown, Shown::Item(_)) || self.sheet.is_some() { return; }
        let now = if self.title.focus_handle(cx).is_focused(window) {
            Some(Spot::Title)
        } else if self.body.focus_handle(cx).is_focused(window) {
            Some(Spot::Body)
        } else {
            None
        };
        let was = self.page.writing.map(|(spot, _)| spot);
        // (A picture opened from the field isn't leaving it: the keyboard comes back when it closes.)
        if was == now || (now.is_none() && crate::image_viewer::is_open(window, cx)) { return; }
        if let Some(spot) = was {
            self.save_spot(spot, cx);
        }
        self.page.writing = now.and_then(|spot| Some((spot, self.whole()?.item.updated.at)));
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
        if !self.whole().is_some_and(|whole| whole.item.can.edit && !whole.told) { return; }
        self.page.editing_body = true;
        self.wants_focus = Some(self.body.focus_handle(cx));
        cx.notify();
    }

    /// Saves what a field says, if it's changed, over the item as it was when the writing began.
    pub(super) fn save_spot(&mut self, spot: Spot, cx: &mut Context<Self>) {
        let base = self.page.writing.filter(|(each, _)| *each == spot).map(|(_, at)| at);
        self.save_written(spot, base, cx);
    }

    /// Saves it over the item as it is now: what a "changed meanwhile" line offers.
    pub(super) fn save_anyway(&mut self, cx: &mut Context<Self>) {
        let Some(spot) = self.page.meanwhile else { return };
        let now = self.whole().map(|whole| whole.item.updated.at);
        self.save_written(spot, now, cx);
    }

    fn save_written(&mut self, spot: Spot, base: Option<f64>, cx: &mut Context<Self>) {
        let Some(whole) = self.whole().cloned() else { return };
        if !whole.item.can.edit || whole.told { return; }
        let id = whole.item.id.clone();
        let mut change = ItemChange { if_updated: base, ..ItemChange::default() };
        let mut paths = Vec::new();
        let kept_text;
        let kept_files;
        match spot {
            Spot::Title => {
                kept_text = self.title.read(cx).text().to_owned();
                kept_files = Vec::new();
                let title = kept_text.trim().to_owned();
                if title == whole.item.title.trim() {
                    self.page.meanwhile = self.page.meanwhile.filter(|kept| *kept != spot);
                    self.page.held = self.page.held.filter(|kept| *kept != spot);
                    return;
                }
                change.title = Some(title);
            }
            Spot::Body => {
                kept_text = self.body.read(cx).text().to_owned();
                let files: Vec<(usize, std::path::PathBuf)> = self.body_composer.read(cx).item_attachments().map(|(key, path)| (key, path.clone())).collect();
                kept_files = files.clone();
                let (body, carried) = attachments::for_save(kept_text.trim(), files);
                self.page.editing_body = self.page.meanwhile == Some(Spot::Body);
                if body == whole.body.trim() && carried.is_empty() {
                    self.page.editing_body = false;
                    self.page.meanwhile = self.page.meanwhile.filter(|kept| *kept != spot);
                    self.page.held = self.page.held.filter(|kept| *kept != spot);
                    return;
                }
                change.body = Some(body);
                paths = carried;
            }
        }
        self.page.held = Some(spot);
        let saved = change.body.clone().filter(|_| paths.is_empty());
        let pasted = crate::pasted::folder(cx);
        let remote = whole.item.computer.is_some() || whole.told;
        let guarded = base.is_some();
        let target = id.clone();
        let visit = self.page.visit;
        self.busy.push(id.clone());
        self.run(
            format!("write-{id}"),
            move |client| {
                change.files = kuvo_box::parts::carried(&paths, client.here() && !remote, &|path| path.starts_with(&pasted)).map_err(kuvo_box::Error::BadAnswer)?;
                client.change_work_item(&id, &change)
            },
            move |this, answer, cx| {
                this.busy.retain(|busy| busy != &target);
                let on_item = matches!(&this.shown, Shown::Item(shown) if shown == &target)
                    && this.page.filled.as_deref() == Some(target.as_str());
                let same_visit = on_item && this.page.visit == visit;
                match answer {
                    Ok(item) => {
                        this.page.kept.remove(&(target.clone(), spot));
                        if same_visit {
                            this.page.meanwhile = None;
                            this.page.held = None;
                            if spot == Spot::Body {
                                this.page.editing_body = false;
                                this.body_composer.update(cx, |composer, cx| composer.clear_attachments(cx));
                            }
                            // (Shown as saved until it's read again, not as it was.)
                            if let (Some(body), Reading::Ready(shown)) = (saved, &mut this.whole)
                                && shown.item.id == item.id
                            {
                                shown.body = body;
                            }
                        } else if on_item && this.page.meanwhile != Some(spot) && this.page.held == Some(spot) {
                            // The same item came back in a newer visit while its save was in flight:
                            // settle the live field as saved if it still holds those words.
                            let current = match spot {
                                Spot::Title => this.title.read(cx).text().to_owned(),
                                Spot::Body => this.body.read(cx).text().to_owned(),
                            };
                            if current == kept_text {
                                this.page.held = None;
                                if spot == Spot::Body {
                                    this.page.editing_body = false;
                                    this.body_composer.update(cx, |composer, cx| composer.clear_attachments(cx));
                                }
                            }
                        }
                        this.took(item, cx);
                    }
                    // Changed meanwhile: said in a line, and what was written stays to save again.
                    Err(kuvo_box::Error::Refused(refusal)) if guarded && refusal.reason.as_deref() == Some("changed-meanwhile") => {
                        if same_visit {
                            this.page.kept.remove(&(target.clone(), spot));
                            this.page.meanwhile = Some(spot);
                            this.page.held = None;
                            if spot == Spot::Body {
                                this.page.editing_body = true;
                            }
                            this.read_newest(cx);
                        } else {
                            this.page.kept.insert((target.clone(), spot), KeptField { text: kept_text, files: kept_files, meanwhile: true, problem: None });
                            if on_item {
                                this.restore_kept(&target, cx);
                            }
                        }
                    }
                    // Not saved: why is said, and what was written stays in its field.
                    Err(error) => {
                        let why = said(&error);
                        if same_visit {
                            this.page.kept.remove(&(target.clone(), spot));
                            if spot == Spot::Body && this.page.held == Some(spot) {
                                this.page.editing_body = true;
                            }
                            this.problem = Some(why);
                        } else {
                            this.page.kept.insert((target.clone(), spot), KeptField { text: kept_text, files: kept_files, meanwhile: false, problem: Some(why) });
                            if on_item {
                                this.restore_kept(&target, cx);
                            }
                        }
                    }
                }
            },
            cx,
        );
    }

    /// Sends a comment, or a reply to one (`key` names the comment it answers).
    pub(super) fn send_comment(&mut self, reply: Option<String>, cx: &mut Context<Self>) {
        let Some(whole) = self.whole().cloned() else { return };
        let key = reply.clone().unwrap_or_else(|| "comment".into());
        let composer = match &reply {
            Some(key) => self.page.replies.get(key).cloned(),
            None => self.page.comment.clone(),
        };
        let Some(composer) = composer else { return };
        if self.page.sending.contains(&key) { return; }
        let files = composer.read(cx).item_attachments().map(|(at, path)| (at, path.clone())).collect();
        let (text, paths) = attachments::for_save(composer.read(cx).field().read(cx).text().trim(), files);
        if text.is_empty() { return; }
        let answers = reply.as_ref().and_then(|key| key.parse::<f64>().ok());
        let mut change = ItemChange { comment: Some((text, answers)), ..ItemChange::default() };
        let pasted = crate::pasted::folder(cx);
        let remote = whole.item.computer.is_some() || whole.told;
        let id = whole.item.id.clone();
        self.page.sending.push(key.clone());
        self.run(
            format!("comment-{key}"),
            move |client| {
                change.files = kuvo_box::parts::carried(&paths, client.here() && !remote, &|path| path.starts_with(&pasted)).map_err(kuvo_box::Error::BadAnswer)?;
                client.change_work_item(&id, &change)
            },
            move |this, answer, cx| {
                this.page.sending.retain(|each| each != &key);
                match answer {
                    Ok(item) => {
                        composer.update(cx, |composer, cx| {
                            composer.clear_attachments(cx);
                            composer.field().update(cx, |field, cx| field.set_text("", cx));
                        });
                        this.took(item, cx);
                    }
                    Err(error) => this.problem = Some(said(&error)),
                }
            },
            cx,
        );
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
                "item-failed" => kuvo_ui::CouldntLoad::new(key, words).line().into_any_element(),
                _ => kuvo_ui::Empty::new(key, words).line().into_any_element(),
            };
            return div().size_full().flex().flex_col().child(self.page_bar(None, cx)).child(div().px(space::S8).child(note)).into_any_element();
        };
        let wide = f32::from(self.viewport.width) >= TWO_COLUMNS;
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

    /// The slim bar pinned over the page: where it is ("Work Queue › #231 its title", the way
    /// back), its ••• menu, and its place in the list it was opened from, with Down and Up.
    fn page_bar(&mut self, item: Option<&Item>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let back = div()
            .id("item-back")
            .debug_selector(|| "item-back".into())
            .flex_none()
            .px(space::S1)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .text_color(c.text_muted)
            .on_click(cx.listener(|this, _, _, cx| this.act(Act::Back, cx)))
            .child(if self.return_to_draft.is_some() { "Back to draft".into() } else { self.scope_name(&self.scope) });
        let here = item.map(|item| {
            div().debug_selector(|| "item-crumb".into()).min_w_0().flex().items_center().gap(space::S2)
                .children(item.label().map(|label| div().flex_none().text_color(c.text_muted).child(label)))
                .child(div().min_w_0().truncate().text_color(c.text).child(item.title.clone()))
        });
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
            .child(back)
            .when(here.is_some(), |d| d.child(kuvo_ui::OpensMark::new()))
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
                .child(spinner("head-spin", IconSize::Nav, c.text_muted))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("At work"))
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
        let can_edit = self.whole().is_some_and(|whole| whole.item.can.edit && !whole.told) && self.return_to_draft.is_none();
        self.title.update(cx, |field, cx| field.set_disabled(!can_edit, cx));
        let mut lines: Vec<AnyElement> = Vec::new();
        for (key, icon, words) in self.page_lines(item) {
            let restore = (key == "item-deleted" && item.can.restore).then(|| Button::new("item-restore", "Restore").size(ButtonSize::Small).on_click(cx.listener({
                let id = item.id.clone();
                move |this, _, _, cx| this.act(Act::Restore(id.clone()), cx)
            })));
            lines.push(self.quiet_line(key, icon, words, restore, cx));
        }
        if self.page.meanwhile == Some(Spot::Title) {
            lines.push(self.meanwhile_line(cx));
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
                    .child(self.title.clone()),
            )
            .children(lines)
            .into_any_element()
    }

/// Why something can't be done to it, in one line each, in the box's words: it's deleted, on its
    /// way elsewhere, or anything else the box says (its computer isn't answering).
    pub fn page_lines(&self, item: &Item) -> Vec<(&'static str, IconName, String)> {
        let why = item.can.why.clone().filter(|why| !why.trim().is_empty());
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

    fn meanwhile_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let save = Button::new("item-save-anyway", "Save Mine").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.save_anyway(cx)));
        self.quiet_line("item-meanwhile", IconName::Info, "It was changed meanwhile, so this wasn’t saved. What you wrote is kept here.".into(), Some(save), cx)
    }

    /// Its description: what it says, a press away from being written in place; a quiet
    /// placeholder of its own height while it's still being read, never nothing.
    fn body_block(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let whole = self.whole().cloned();
        let loading = match &whole {
            None => !matches!(self.whole, Reading::Failed(_)),
            Some(whole) => whole.partial,
        };
        if loading {
            return div().debug_selector(|| "item-body-loading".into()).min_h(px(72.)).child(LoadingLabel::new("item-body-loading-label", "Loading…").compact()).into_any_element();
        }
        let Some(whole) = whole else {
            let why = match &self.whole { Reading::Failed(why) => why.clone(), _ => String::new() };
            return kuvo_ui::CouldntLoad::new("item-failed", format!("The rest of it couldn’t be read: {why}")).line().into_any_element();
        };
        if whole.told {
            // (Its computer isn't answering: why is said once, under its title.)
            return div().into_any_element();
        }
        let can_edit = whole.item.can.edit && self.return_to_draft.is_none() && !self.busy.contains(&item.id);
        let editing = self.page.editing_body && can_edit;
        let block = if editing {
            let extras = self.decorate_editor(false, false, true, cx);
            div().debug_selector(|| "item-body-editor".into()).flex().flex_col().gap(space::S2)
                .child(self.body_composer.clone())
                .when(!extras.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(extras)))
                .when(self.body_composer.read(cx).item_attaching(), |d| d.child(div().flex().child(
                    Button::new("item-body-attach", "Attach").icon(IconName::Paperclip).ghost().size(ButtonSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| this.body_composer.update(cx, |composer, cx| composer.pick_files(cx)))))))
                .into_any_element()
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
            .when(self.page.meanwhile == Some(Spot::Body), |d| d.child(self.meanwhile_line(cx)))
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
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(who(&note.by)))
                    .child(div().flex_1().text_ui(TypeSize::Caption).text_color(c.text_faint).child(note.at_words.clone().unwrap_or_default()))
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
            let composer = self.comment_box(Some(key.clone()), attach, cx);
            self.composer_card(&format!("reply-{ix}"), composer, Some(key), cx)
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
                } else if event.keystroke.key == "escape" {
                    this.cancel_note(cx);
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
        let sending = self.page.sending.contains(&sending_key);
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
            let mark: AnyElement = if session.working { spinner(SharedString::from(format!("session-spin-{id}")), IconSize::Nav, c.text_muted).into_any_element() } else { Icon::new(IconName::Message).color(c.icon).into_any_element() };
            let title = Some(session.title.clone()).filter(|title| !title.trim().is_empty()).unwrap_or_else(|| "New Session".into());
            let selector = format!("item-session-{id}");
            let row = NavRow::new(SharedString::from(selector.clone()), title).leading(mark)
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
