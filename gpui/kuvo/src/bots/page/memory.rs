//! Memory: a bot's notes as rows that open in place, each to read, and one to edit.
use super::*;
use crate::bots::{computer_name, overview::Reach, memory::{MemoryDraft, NoteBody}};
use kuvo_box::bot_memory::Note;
use kuvo_ui::{LoadingRows, LoadingText, RowShape, Toast, markdown::{Markdown, Selectable}};

/// The find field at the tab line's end.
const FIND_WIDTH: gpui::Pixels = px(176.);
/// A page less wide than this has no room there for the field beside words.
const ROOM_FOR_BOTH: gpui::Pixels = px(704.);
/// The most lines a note's row says of it.
const GIST_LINES: usize = 2;

pub(super) fn shape() -> RowShape {
    RowShape::new(px(0.)).spacing(RowSpacing::Dense).ruled().end(space::S8)
}

/// An open note's head.
fn head_height() -> gpui::Pixels {
    space::S3 + TypeSize::Body.line_height() + space::S1
}

impl BotsView {
    pub(super) fn notes_heading(&self, always: bool, count: usize) -> AnyElement {
        let (id, title) = if always { ("bot-notes-always", "Read every time") } else { ("bot-notes-looked-up", "Looked up when needed") };
        let header = ListHeader::new(id, title).ruled(always);
        if count > 0 { header.count(count.to_string()) } else { header }.into_any_element()
    }

    pub(super) fn notes_loading(&self) -> AnyElement {
        div()
            .debug_selector(|| "memory-loading".into())
            .child(self.notes_heading(true, 0))
            .child(LoadingRows::new("memory-loading-main", "Loading memory", shape()).count(1))
            .child(self.notes_heading(false, 0))
            .child(LoadingRows::new("memory-loading-rows", "Loading memory", shape()).count(6))
            .into_any_element()
    }

    /// The tab line's end: a field to look through many notes with, and how its computer stands.
    /// Where there's room for one of them, the words, and a button that opens the field.
    pub(super) fn memory_end(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let words = self.standing().map(|words| self.standing_words(words, cx));
        if !self.can_find(cx) {
            return words;
        }
        let width = self.page_width.get();
        let tight = words.is_some() && width > px(0.) && width < kuvo_ui::theme::scaled(ROOM_FOR_BOTH);
        if tight && !self.overview.memory.finding && self.find.read(cx).text().is_empty() {
            let open = Button::icon_only("bot-memory-find-open", IconName::Search, "Find a Note").ghost().size(ButtonSize::Small);
            return Some(
                div().flex().items_center().gap(space::S2).min_w_0().children(words).child(open.on_click(cx.listener(|this, _, _, cx| this.start_finding(cx)))).into_any_element(),
            );
        }
        let field = kuvo_ui::SearchField::new("bot-memory-find", &self.find).filled().dense().width(FIND_WIDTH).on_clear(cx.listener(|this, _, _, cx| this.find_nothing(cx)));
        Some(div().flex().items_center().gap(space::S4).min_w_0().children(words.filter(|_| !tight)).child(div().flex_none().child(field)).into_any_element())
    }

    pub(super) fn nothing_found(&self, looked_for: &str, words: String, cx: &mut Context<Self>) -> AnyElement {
        Empty::new("memory-nothing-found", format!("No note has “{looked_for}”"))
            .then(words)
            .action(Button::new("bot-memory-find-all", "Show All Notes").on_click(cx.listener(|this, _, _, cx| this.find_nothing(cx))))
            .page()
            .into_any_element()
    }

    /// None written yet.
    pub(super) fn no_notes(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(bot) = self.bot() else { return div().into_any_element() };
        let (id, session) = (bot.id.clone(), bot.session.clone());
        if let Some(computer) = self.last_known() {
            return Empty::new("memory-empty", format!("No notes when {computer} was last online"))
                .then(format!("Any it wrote since show when {computer} is back."))
                .page()
                .into_any_element();
        }
        Empty::new("memory-empty", "Nothing yet")
            .then(format!("{} writes down here what it should still know next time: how you like things done, how something is set up, where work stands. You can change or remove any of it.", bot.name))
            .action(Button::new("bot-memory-tell", "Tell It Something").on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(super::super::BotsEvent::Chat { bot: id.clone(), session: session.clone(), draft: Some("Remember that ".into()) });
            })))
            .page()
            .into_any_element()
    }

    /// A note's row: what it's called and about, when it changed, and, once it's open, what can be
    /// done with it. `stuck`: the one that stays in view over its text.
    pub(super) fn note_row(&self, note: &Note, open: bool, draft: bool, found: Option<(String, std::ops::Range<usize>)>, cx: &mut Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        let file = note.file.clone();
        let editing = self.overview.memory.editing.as_ref() == Some(&file);
        let id = format!("bot-note-{file}");
        let mut row = ListRow::new(SharedString::from(id.clone()), note.title.clone()).selector(id).spacing(RowSpacing::Dense).ruled(!open);
        if !open {
            let gist = note.failed.clone().unwrap_or_else(|| note.says().to_owned());
            if let Some((words, found)) = found {
                row = row.description_found(words, found).description_lines(GIST_LINES);
            } else if !gist.is_empty() {
                row = row.description(gist).description_lines(GIST_LINES);
            }
            if let Some(line) = note.line.clone() {
                row = row.below(self.note_line(&file, line, cx));
            }
        }
        if editing {
            if let Some(controls) = self.memory_draft().and_then(|draft| self.editing_controls(draft, cx)) {
                row = row.end_slot(apart(controls));
            }
            return row.into_any_element();
        }
        let when = if draft { Some("Draft".to_owned()) } else { note.changed.map(|at| crate::time::relative(at, self.now(), crate::time::Direction::Past).words) };
        if let Some(words) = when {
            let selector = format!("bot-note-when-{file}");
            row = row.end_slot(div().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(words));
        }
        if open && !matches!(self.note_body(&file), NoteBody::Coming | NoteBody::Away(_)) {
            row = row.end_slot(apart(self.note_controls(&file, draft, cx)));
        }
        if note.failed.is_some() {
            return row.muted(true).into_any_element();
        }
        row.toggle(open).tab_stop().on_click(cx.listener(move |this, _, _, cx| this.toggle_note(&file, cx))).into_any_element()
    }

    fn note_line(&self, file: &str, line: String, cx: &App) -> gpui::Div {
        let selector = format!("bot-note-line-{file}");
        div().debug_selector(move || selector).max_w(READING_WIDTH).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(line)
    }

    /// Edit, and the rest of what can be done with an open note.
    fn note_controls(&self, file: &str, draft: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (edited, menu, named) = (file.to_owned(), file.to_owned(), file.trim_start_matches("memory/").to_owned());
        let (path, removes, removed) = (self.note_path(file), self.can_remove_note(file), file.to_owned());
        let this = cx.entity();
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .when(self.can_edit_note(file), |d| {
                d.child(
                    Button::new("bot-note-edit", if draft { "Continue" } else { "Edit" })
                        .outlined()
                        .size(ButtonSize::Small)
                        .on_click(cx.listener(move |this, _, _, cx| this.edit_note(&edited, cx))),
                )
            })
            .child(
                PopoverMenu::button("bot-note-menu", Button::icon_only("bot-note-more", IconName::More, "More").ghost().size(ButtonSize::Small), move |_, cx| {
                    let (copied, opened, file, path) = (this.clone(), this.clone(), menu.clone(), path.clone());
                    let (named, remove) = (named.clone(), removes.then(|| (this.clone(), removed.clone())));
                    cx.new(|cx| {
                        let menu = Menu::new(cx).entry(MenuEntry::new("Copy Text").icon(IconName::Copy).on_select(move |_, cx| copied.update(cx, |this, cx| this.copy_note(&file, cx))));
                        let menu = match path {
                            Some(path) => menu.entry(MenuEntry::new(format!("Open {named}")).icon(IconName::File).on_select(move |_, cx| {
                                opened.update(cx, |this, cx| this.open_note_file(path.clone(), cx));
                            })),
                            None => menu,
                        };
                        match remove {
                            Some((this, file)) => menu.separator().entry(MenuEntry::new("Remove Note").icon(IconName::Trash).destructive().on_select(move |_, cx| {
                                this.update(cx, |this, cx| this.remove_note(&file, cx));
                            })),
                            None => menu,
                        }
                    })
                })
                .align_right(),
            )
    }

    /// Cancel and Save, in the note's head; none while the two versions are being picked between.
    fn editing_controls(&self, draft: &MemoryDraft, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if draft.conflict.is_some() {
            return None;
        }
        let saving = self.is_busy("memory");
        let held = self.read_only() || !draft.changed(cx) || self.bot().is_none_or(|bot| self.change_pending(&bot.id));
        Some(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(Button::new("bot-memory-cancel", "Cancel").ghost().size(ButtonSize::Small).disabled(saving).on_click(cx.listener(|this, _, _, cx| this.cancel_note(cx))))
                .child(
                    Button::new("bot-memory-save", "Save")
                        .primary()
                        .size(ButtonSize::Small)
                        .loading(saving)
                        .disabled(!saving && held)
                        .on_click(cx.listener(|this, _, _, cx| this.save_note(cx))),
                ),
        )
    }

    /// What's under an open note's head.
    pub(super) fn note_text(&self, file: &str, body: NoteBody, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(note) = self.shown_note(file) else { return div().into_any_element() };
        // (A summary taken from its text gives its place to the text; one of its own stays over it.)
        let says = body != NoteBody::Editing && !note.says().is_empty() && (note.summary.is_some() || !matches!(body, NoteBody::Read(_)));
        let gist = says.then(|| {
            let selector = format!("bot-note-gist-{file}");
            // (Where it was in the row, so that opening the note doesn’t move it.)
            div().debug_selector(move || selector).mt(-space::S0_5).max_w(kuvo_ui::row::DESCRIPTION_WIDTH).text_ui(TypeSize::Small).text_color(c.text_muted).child(note.says().to_owned())
        });
        let line = note.line.clone().map(|line| self.note_line(file, line, cx));
        let inner: AnyElement = match body {
            NoteBody::Read(_) => {
                let Some(blocks) = self.kept_notes().and_then(|kept| kept.blocks(file)) else { return div().into_any_element() };
                let (this, selector) = (cx.entity().downgrade(), format!("bot-note-text-{file}"));
                div()
                    .debug_selector(move || selector)
                    .max_w(READING_WIDTH)
                    .child(
                        Markdown::from_blocks(SharedString::from(format!("note-{file}")), blocks)
                            .wrap_code()
                            .selectable(Selectable::new(self.selection.clone(), file.to_owned(), &[]))
                            .on_link(Rc::new(move |link: &str, _: &mut Window, cx: &mut App| {
                                this.update(cx, |this, cx| this.follow_note(link, cx)).ok();
                            })),
                    )
                    .into_any_element()
            }
            NoteBody::Coming => div().max_w(READING_WIDTH).child(LoadingText::new(SharedString::from(format!("bot-note-coming-{file}")), "Loading this note")).into_any_element(),
            NoteBody::Away(words) => {
                let selector = format!("bot-note-away-{file}");
                div().debug_selector(move || selector).max_w(READING_WIDTH).text_ui(TypeSize::Caption).text_color(c.text_faint).child(words).into_any_element()
            }
            NoteBody::Editing => self.note_editor(cx),
        };
        div()
            .pb(space::S5)
            .border_b_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .gap(space::S2)
            .children(gist)
            .children(line)
            .child(inner)
            .into_any_element()
    }

    fn note_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = self.memory_draft() else { return div().into_any_element() };
        let c = cx.theme().colors.clone();
        apart(
            div()
                .id("bot-memory-editor")
                .debug_selector(|| "bot-memory-editor".into())
                .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.save_note(cx);
                    } else {
                        kuvo_ui::tab_order::moves_focus(event, window, cx);
                    }
                }))
                .flex()
                .flex_col()
                .gap(space::S3)
                .children(self.edit_notice(draft, cx))
                .children(draft.summary.as_ref().map(|summary| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(space::S1)
                        .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("In short"))
                        .child(framed().child(kuvo_ui::TextInput::new(summary).selector("bot-memory-summary").multi_line(1)))
                }))
                .child(framed().child(kuvo_ui::TextInput::new(&draft.field).selector("bot-memory-field").multi_line(4))),
        )
        .into_any_element()
    }

    /// What was written changed where it was written on: what differs, and which of the two stays.
    /// `picks`: theirs, then yours.
    pub(super) fn pick_between(
        &self,
        id: &'static str,
        title: String,
        labels: [&str; 2],
        sides: Option<[(String, String); 2]>,
        picks: [fn(&mut Self, &mut Context<Self>); 2],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = cx.theme().colors.clone();
        let named = |part: &str| SharedString::from(format!("{id}-{part}"));
        let [theirs, mine] = picks;
        let notice = Notice::inline(named("conflict"), NoticeTone::Warning, title)
            .trailing(
                div()
                    .flex()
                    .gap(space::S2)
                    .child(Button::new(named("theirs"), labels[0].to_owned()).outlined().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| theirs(this, cx))))
                    .child(Button::new(named("mine"), labels[1].to_owned()).outlined().size(ButtonSize::Small).disabled(self.read_only()).on_click(cx.listener(move |this, _, _, cx| mine(this, cx)))),
            )
            .callout();
        let side = |part: &str, (who, words): (String, String)| {
            let id = named(part).to_string();
            let words = if words.is_empty() { div().text_color(c.text_faint).child("Nothing") } else { div().child(words) };
            div()
                .debug_selector(move || id)
                .flex()
                .gap(space::S3)
                .px(space::S3)
                .py(space::S2)
                .child(div().w(px(64.)).flex_none().truncate().text_color(c.text_faint).child(who))
                .child(words.flex_1().min_w_0())
        };
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(notice)
            .children(sides.map(|[theirs, yours]| {
                div()
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.sunken)
                    .text_ui(TypeSize::Small)
                    .child(side("conflict-theirs", theirs))
                    .child(div().h(px(1.)).bg(c.border))
                    .child(side("conflict-yours", yours))
            }))
            .into_any_element()
    }

    /// Over the words being edited: that the bot changed them too, that its computer went away, or
    /// why they weren't taken.
    fn edit_notice(&self, draft: &MemoryDraft, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let bot = self.bot()?;
        let name = bot.name.clone();
        if let Some(changed) = &draft.conflict {
            let title = if changed.gone { format!("{name} removed this note while you were editing") } else { format!("{name} changed this note while you were editing") };
            let (theirs, mine) = if changed.gone { ("Let It Go".to_owned(), "Save It Again") } else { (format!("Keep {name}’s"), "Save Mine") };
            let sides = (!changed.gone).then(|| [(name, changed.theirs.clone()), ("You".into(), changed.yours.clone())]);
            return Some(self.pick_between("bot-memory", title, [&theirs, mine], sides, [Self::keep_theirs, Self::save_mine], cx));
        }
        if draft.lost {
            let computer = computer_name(&self.computer(bot)).to_owned();
            let (title, then) = if self.reach() == Reach::Asleep {
                (format!("{computer} didn’t wake up, so this isn’t saved"), "Save to try again.")
            } else {
                (format!("{computer} went offline before this was saved"), "Save them when it’s back.")
            };
            return Some(
                Notice::inline("bot-memory-lost", NoticeTone::Info, title)
                    .leading(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon))
                    .detail(format!("Your words are kept on {}. {then}", crate::launch::HERE_IN_WORDS))
                    .callout()
                    .into_any_element(),
            );
        }
        draft.error.clone().map(|error| Notice::said("bot-memory-error", NoticeTone::Error, error).callout().into_any_element())
    }

    /// Measures the page as it's drawn, and draws it again where its width changed.
    pub(super) fn measure(&self) -> impl IntoElement {
        let width = self.page_width.clone();
        gpui::canvas(
            move |bounds, window, cx| {
                if width.replace(bounds.size.width) != bounds.size.width {
                    window.defer(cx, |window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    // MARK: What stays in view

    /// The open note whose text is under the tab line, and how far down its head is drawn there.
    pub(super) fn stuck_note(&self) -> Option<(usize, gpui::Pixels)> {
        if self.overview.tab != crate::bots::overview::Tab::Memory || !self.tabs_stuck() {
            return None;
        }
        let (view, height) = (self.list.viewport_bounds(), head_height());
        let line = view.top() + tab_line();
        for ix in self.list.logical_scroll_top().item_ix..self.items.len() {
            let bounds = self.list.bounds_for_item(ix)?;
            if bounds.top() >= line + height {
                return None;
            }
            if bounds.bottom() > line
                && matches!(self.items[ix], Item::NoteBody { .. })
                && self.list.bounds_for_item(ix - 1).is_none_or(|head| head.top() < line)
            {
                return Some((ix - 1, tab_line().min(bounds.bottom() - view.top() - height)));
            }
        }
        None
    }

    /// The head of the note being read, over its text.
    pub(super) fn stuck_head(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (ix, top) = self.stuck_note()?;
        let Item::MemoryNote { note, open, draft, found, .. } = self.items.get(ix)?.clone() else { return None };
        let surface = cx.theme().colors.surface;
        Some(div().absolute().top(top).left_0().right_0().child(column(div().occlude().bg(surface).child(self.note_row(&note, open, draft, found, cx)))).into_any_element())
    }

    pub(super) fn toast_shown(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let toasted = self.toasted.as_ref()?;
        let toast = Toast::new(format!("bot-toast-{}", toasted.id), toasted.words.clone());
        let undo = toasted.has_undo().then(|| Button::new("bot-undo", "Undo").on_click(cx.listener(|this, _, _, cx| this.undo(cx))));
        Some(if let Some(undo) = undo { toast.action(undo) } else { toast }.into_any_element())
    }
}
