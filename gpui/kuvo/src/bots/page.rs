//! Draw the bot profile, its settings and sessions, New Bot, and the pickers and confirmation sheets.

mod job;
mod overview;
mod memory;
mod work;

use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{
    AnyElement, App, AppContext as _, Context, Focusable as _, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, list,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::Look;
use kuvo_ui::{
    ActiveTheme, Empty, Icon, IconName, IconSize, ListHeader, ListRow, Notice, RowSpacing, StyledType, Tone as NoticeTone, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu, Tooltip},
    theme::{radius, space},
};

use std::{rc::Rc, sync::Arc};

use super::{Act, BotsView, Control, Item, ProfileField, Row, Sheet, Shown, Tone};
use crate::model_picker::{Catalog, ModelPicker};
use crate::areas::{Reading, bot_face};

/// The widest the page's cards grow (Settings' width).
const PAGE_WIDTH: f32 = 720.;
/// Room over the tab line, which goes as it reaches the page's top.
pub(super) const OVER_TABS: gpui::Pixels = space::S3;
/// As wide as a note's text and the job's get.
const READING_WIDTH: gpui::Pixels = px(640.);
/// How far a field's frame reaches past its words, so that they stay where they were read.
const FRAME: gpui::Pixels = px(13.);
const ELSEWHERE_AVATAR_SIZE: f32 = 96.;
fn focus_by_tab(event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    let modifiers = event.keystroke.modifiers;
    if event.keystroke.key != "tab" || modifiers.platform || modifiers.alt || modifiers.control || modifiers.function {
        return false;
    }
    if modifiers.shift {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    window.prevent_default();
    cx.stop_propagation();
    true
}

/// The tab line's height, wherever it is.
pub(super) fn tab_line() -> gpui::Pixels {
    px(44.)
}

/// In a column as wide as a page's cards, in the middle.
fn column(body: impl IntoElement) -> gpui::Div {
    div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body))
}

/// Around a field whose words were just read in the same place.
fn framed() -> gpui::Div {
    div().mx(-FRAME).max_w(READING_WIDTH + FRAME * 2.)
}

/// Controls in a row that's pressed itself, or in a text that's selected: a press on them is theirs.
fn apart(element: impl IntoElement) -> gpui::Div {
    div().on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(element)
}

impl BotsView {
    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let body: AnyElement = match item {
            Item::Title(title) => div().pt(space::S8).pb(space::S2).text_ui(TypeSize::Title).medium().text_color(c.text).child(title).into_any_element(),
            Item::Profile => div().pt(space::S2).child(self.profile_fields(cx)).into_any_element(),
            Item::Job(body) => self.job(body, cx),
            Item::NotesHeading { always, count } => self.notes_heading(always, count),
            Item::MemoryNote { note, open, draft, found, .. } => self.note_row(&note, open, draft, found, cx),
            Item::NoteBody { file, body } => self.note_text(&file, body, cx),
            Item::NoNotes => self.no_notes(cx),
            Item::NothingFound { looked_for, words } => self.nothing_found(&looked_for, words, cx),
            Item::Loading(tab) => self.loading(tab),
            Item::NotRead { tab, words, retrying } => self.not_read(tab, words, retrying, cx),
            Item::OutOfReach(tab) => self.out_of_reach(tab),
            Item::Tabs => div().pt(OVER_TABS).child(self.tabs(cx)).into_any_element(),
            Item::Heading(id, title, note) => {
                let first = matches!(ix.checked_sub(1).and_then(|before| self.items.get(before)), Some(Item::Tabs));
                self.heading(id, title, note, first, cx)
            }
            Item::WorkRow(row) => self.work_row(row, cx),
            Item::MoreSessions { shown, rest } => self.more_sessions(shown, rest, cx),
            Item::NoWork { name } => self.no_work(name, cx),
            Item::Head(bot) => self.head(&bot, cx),
            Item::ElsewhereHead { key, name, look, line } => {
                let moving = self.move_status(&key, cx);
                div()
                .debug_selector({ let key = key.clone(); move || format!("elsewhere-head-{key}") })
                .pt(space::S8)
                .flex()
                .flex_col()
                .gap(space::S4)
                .child(div().flex().justify_center().child(self.avatar(&key, look.as_ref(), false, px(ELSEWHERE_AVATAR_SIZE), cx)))
                .child(div().text_ui(TypeSize::Title).medium().child(name))
                .child(moving.unwrap_or_else(|| {
                    // (What it says, for tests: "bot-line-Unfinished · Lives on lab".)
                    let said = format!("bot-line-{line}");
                    div().debug_selector(move || said).text_ui(TypeSize::Small).text_color(c.text_muted).child(line).into_any_element()
                }))
                .into_any_element()
            }
            Item::Notice { key, tone, title, words } => {
                let notice = match tone {
                    // (Waiting is quiet: a grey clock, never an alert's colour.)
                    Tone::Waiting => Notice::inline(key, NoticeTone::Info, title).leading(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.icon)),
                    Tone::Refused => Notice::inline(key, NoticeTone::Warning, title),
                };
                div().pt(space::S4).child(notice.detail(words).callout()).into_any_element()
            }
            Item::Row(row) => self.setting_row(*row, cx),
            Item::Note { key, words, busy: true } => kuvo_ui::small::LoadingLabel::new(gpui::SharedString::from(key), words).into_any_element(),
            Item::Note { key, words, .. } => kuvo_ui::Empty::new(gpui::SharedString::from(key), words).line().into_any_element(),
            Item::Failed { key, words } => kuvo_ui::CouldntLoad::new(gpui::SharedString::from(key), words).line().on_retry(cx.listener(|this, _, _, cx| this.act(Act::TryAgain, cx))).into_any_element(),
            Item::Empty { none } => self.empty(none, cx),
            Item::End => div().h(space::S10).into_any_element(),
        };
        column(body).into_any_element()
    }

    fn move_status(&self, bot: &str, cx: &App) -> Option<AnyElement> {
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
        self.moves.as_ref()?.read(cx).row_status(&target, cx)
    }

    fn focused_profile_field(&self, window: &Window, cx: &App) -> Option<ProfileField> {
        ProfileField::INLINE.into_iter().find(|&field| self.profile_field(field).focus_handle(cx).is_focused(window))
    }

    fn profile_fields(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = |row: &'static str, label: &'static str, key: &'static str, input: &gpui::Entity<kuvo_ui::TextField>| {
            ListRow::new(row, label).selector(row).ruled(true).spacing(RowSpacing::Dense).value(div().debug_selector(move || key.into()).child(input.clone()))
        };
        let errors = self.profile_errors().map(str::to_owned).collect::<Vec<_>>();
        div()
            .id("bot-profile-fields")
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                if let Some(field) = this.focused_profile_field(window, cx) {
                    this.queue_profile(&[field], false, cx);
                }
            }))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let focused = this.focused_profile_field(window, cx);
                if focus_by_tab(event, window, cx) {
                    // Focus listeners run on paint, so record a Tab even between two frames.
                    if let Some(field) = focused && focused != this.focused_profile_field(window, cx) {
                        this.queue_profile(&[field], false, cx);
                    }
                }
            }))
            .child(field("bot-profile-name", "Name", "bot-name-field", &self.name))
            .child(field("bot-profile-description", "In a few words", "bot-job-line", &self.line))
            .when(!errors.is_empty() && self.sheet().is_none(), |d| {
                d.child(div().debug_selector(|| "bot-edit-error".into()).py(space::S2)
                    .flex().flex_col()
                    .children(errors.into_iter().map(|error| {
                        let selector = format!("bot-edit-error-{error}");
                        kuvo_ui::Notice::said(selector, kuvo_ui::Tone::Error, error)
                    })))
            })
            .into_any_element()
    }

    fn avatar(&self, id: &str, look: Option<&Look>, editable: bool, size: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let avatar = face_or_blank(id, look, size);
        let can_edit = editable && (look.is_some() || self.first_look().is_some()) && self.can_open_editor();
        let c = cx.theme().colors.clone();
        let group: SharedString = format!("bot-avatar-{id}").into();
        let badge = if size >= px(80.) { px(28.) } else { px(20.) };
        let glyph = if badge >= px(24.) { IconSize::Nav } else { IconSize::XSmall };
        div()
            .id("bot-avatar")
            .relative()
            .flex_none()
            .size(size)
            .rounded(radius::PILL)
            .child(avatar)
            .when(can_edit, |d| d
                .debug_selector(|| "bot-avatar-edit".into())
                .group(group.clone())
                .tab_index(0)
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .focus_visible(|s| s.bg(c.selected))
                .tooltip(|_, cx| Tooltip::new("Change avatar").build(cx))
                .on_click(cx.listener(|this, _, _, cx| this.act(Act::EditLook, cx)))
                .child(div()
                    .debug_selector(|| "bot-avatar-pencil".into())
                    .absolute()
                    .bottom(space::S0_5)
                    .right(space::S0_5)
                    .size(badge)
                    .rounded(radius::PILL)
                    .border_2()
                    .border_color(c.surface)
                    .bg(c.card)
                    .flex()
                    .items_center()
                    .justify_center()
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .child(Icon::new(IconName::Pencil).size(glyph).color(c.icon))))
            .into_any_element()
    }

    #[cfg(feature = "shots")]
    pub fn avatar_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let head = self.list.bounds_for_item(0)?;
        let half = (space::S8 + space::S6) / 2.;
        Some(gpui::point(
            head.left() + space::S8.max((head.size.width - px(PAGE_WIDTH)) / 2.) + half,
            head.top() + space::S8 + half,
        ))
    }

    #[cfg(feature = "shots")]
    pub fn personality_menu_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let ix = self.items.iter().position(|item| matches!(item, Item::Row(row) if row.key == "bot-personality"))?;
        Some(self.list.bounds_for_item(ix)?.center())
    }

    #[cfg(feature = "shots")]
    pub fn delete_row_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let ix = self.items.iter().position(|item| matches!(item, Item::Row(row) if row.key == "bot-delete"))?;
        Some(self.list.bounds_for_item(ix)?.center())
    }

    #[cfg(feature = "shots")]
    pub fn scroll_page(&self, by: gpui::Pixels) {
        self.list.scroll_by(by);
    }

    /// Where a row of the Work tab is drawn.
    #[cfg(feature = "shots")]
    pub fn work_row_bounds(&self, id: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.list.bounds_for_item(self.items.iter().position(|item| matches!(item, Item::WorkRow(row) if row.id == id))?)
    }

    #[cfg(feature = "stand-in")]
    pub fn note_row_bounds(&self, file: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.list.bounds_for_item(self.items.iter().position(|item| matches!(item, Item::MemoryNote { note, .. } if note.file == file))?)
    }

    #[cfg(feature = "stand-in")]
    pub fn scroll_to_end(&self) {
        self.list.scroll_to_end();
    }

    /// A setting: its name, what it's on, and what a press opens.
    fn setting_row(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, title, detail, control } = row;
        if control == Control::Delete {
            let ready = self.can_delete();
            let row = ListRow::new("bot-delete-button", title).selector("bot-delete-button").inset().spacing(RowSpacing::Dense).danger(ready).muted(!ready)
                .when(ready, |row| row.tab_stop().on_click(cx.listener(|this, _, _, cx| this.act(Act::Delete, cx))));
            return div().pt(space::S6).child(row).into_any_element();
        }
        let popover = SharedString::from(format!("{key}-popover"));
        let opens = matches!(control, Control::Menu { .. } | Control::Model { .. } | Control::MoveTo { .. });
        let row = |value: AnyElement, cx: &App| {
            let c = &cx.theme().colors;
            let (selector, detail_selector) = (if opens { format!("{key}-menu") } else { key.clone() }, format!("{key}-detail"));
            let value = div().flex().items_center().gap(space::S2).min_w_0().child(value)
                .when(!detail.is_empty(), |d| d.child(div().debug_selector(move || detail_selector).flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(detail.clone())));
            ListRow::new(SharedString::from(selector.clone()), title.clone()).selector(selector).ruled(true).spacing(RowSpacing::Dense).value(value)
                // (What it opens, opens on its press.)
                .when(opens, |row| row.opens(|_, _, _| {}))
        };
        let words = |said: String| {
            let selector = format!("{key}-value");
            div().debug_selector(move || selector).truncate().child(said).into_any_element()
        };
        match control {
            Control::Delete => unreachable!("drawn above"),
            Control::Text(said) => row(words(said), cx).into_any_element(),
            // Dependencies can arrive separately: only the first pending one says that we're reading.
            Control::Busy(said) if said.starts_with("Loading") && self.loading_control.as_deref() != Some(&key) => row(div().h(TypeSize::Body.line_height()).into_any_element(), cx).into_any_element(),
            Control::Busy(said) => row(div().h(TypeSize::Body.line_height()).flex().items_center().child(kuvo_ui::small::LoadingLabel::new(SharedString::from(format!("{key}-busy")), said).flush()).into_any_element(), cx).into_any_element(),
            Control::MoveTo { bot, computer, source } => {
                let trigger = row(words(computer.clone()), cx);
                let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
                match &self.moves {
                    Some(moves) => crate::moves::MovesView::settings_picker(moves, popover, trigger, computer, target, source, cx).fill().into_any_element(),
                    None => trigger.into_any_element(),
                }
            }
            Control::Model { shown, current } => {
                let mark = current.as_ref().and_then(|model| Some((model.provider_id.clone(), model_mark(&model.provider_id, IconSize::Medium)?)));
                let selector = format!("bot-model-value-{shown}");
                let value = div().flex().items_center().gap(space::S2).min_w_0()
                    .children(mark.map(|(provider, mark)| div().flex_none().debug_selector(move || format!("bot-model-provider-{provider}")).child(mark)))
                    .child(div().debug_selector(move || selector).truncate().child(shown));
                let trigger = row(value.into_any_element(), cx);
                PopoverMenu::view(popover, trigger, self.model_opener(current, None, cx)).fill().into_any_element()
            }
            Control::Menu { shown, choices, personality } => {
                let trigger = row(words(shown), cx);
                self.menu_popover(popover, trigger, choices, personality, cx).fill().into_any_element()
            }
        }
    }

    /// What opens the model picker: on a bot, its model and effort; on New Bot (`new`: what its
    /// first choice, the box's, says), the model and effort it's made with.
    pub(super) fn model_opener(&self, current: Option<kuvo_box::typed::ModelRef>, new: Option<(String, String)>, cx: &mut Context<Self>) -> impl Fn(&mut Window, &mut App) -> gpui::Entity<ModelPicker> + 'static {
        let (this, kept) = (cx.entity().downgrade(), cx.entity().downgrade());
        let client = self.owner_client();
        let view = this.clone();
        let for_form = new.is_some();
        let on_effort: crate::model_picker::OnEffort = Rc::new(move |picked, _, cx| {
            let act = if for_form { Act::FormEffort(picked) } else { Act::SetEffort(picked) };
            view.update(cx, |view, cx| view.act(act, cx)).ok();
        });
        move |window: &mut Window, cx: &mut App| {
            // (What the box last said, read as it opens rather than copied as it's drawn.)
            let offered = this.upgrade().and_then(|view| view.read(cx).offered_models().cloned()).unwrap_or_default();
            let mut catalog = Catalog::new(&offered, |_| true);
            let is_new = new.is_some();
            if let Some((title, line)) = new.clone() {
                // (Its row has the mark of the model the box starts a bot on.)
                let starting = this.upgrade().and_then(|view| match &view.read(cx).starting {
                    crate::areas::Reading::Ready(model) => model.clone(),
                    _ => None,
                });
                catalog = catalog.with_unset(title, line, current.is_none()).unset_model(starting);
            }
            let (this, kept, client, current, starred) = (this.clone(), kept.clone(), client.clone(), current.clone(), offered.starred.clone());
            cx.new(|cx| {
                ModelPicker::new(
                    Arc::new(catalog),
                    starred,
                    current,
                    Some(client),
                    Rc::new(move |picked, _, cx| {
                        let act = match (is_new, picked) {
                            (true, picked) => Act::FormModel(picked),
                            (false, Some(picked)) => Act::SetModel(picked),
                            (false, None) => return,
                        };
                        this.update(cx, |this, cx| this.act(act, cx)).ok();
                    }),
                    window,
                    cx,
                )
                .save_together(!is_new)
                .reasoning(Some(on_effort.clone()), true)
                .refresh_when_opened(Some(offered), crate::model_picker::RefreshModels::Offered { folder: None, session: None, side: None }, window, cx)
                .on_starred(Rc::new(move |starred, cx| {
                    kept.update(cx, |this, _| this.keep_starred(starred)).ok();
                }))
            })
        }
    }

    /// The look of the bot `id`, here or on another computer, where it's known.
    fn face_look(&self, id: &str) -> Option<Look> {
        self.bots()
            .and_then(|bots| bots.bots.iter().find(|b| b.id == id))
            .map(|b| b.look.clone())
            .or_else(|| self.listed_there(id).and_then(|bot| bot.look.clone()))
    }

    /// A menu of `choices` (each one's name, a line under it, what it does, whether it's on) under
    /// `trigger`, made only as it opens. A personality's line is its whole description. (An away
    /// computer in Runs on is listed, and can't be picked.)
    pub(super) fn menu_popover(&self, popover: SharedString, trigger: impl IntoElement, choices: Vec<(String, String, Act, bool)>, personality: bool, cx: &mut Context<Self>) -> PopoverMenu {
        let this = cx.entity().downgrade();
        let choices: Vec<_> = choices.into_iter().map(|(label, detail, act, checked)| {
            let disabled = self.unpickable(&act);
            // A bot to pick (Add Bot…) leads with its face, the one drawn for it elsewhere.
            let face = match &act {
                Act::Source(row) => Some((row.id.clone(), self.face_look(&row.id))),
                _ => None,
            };
            (label, detail, act, checked, disabled, face)
        }).collect();
        PopoverMenu::new(popover, trigger, move |_, cx| {
            let (choices, this) = (choices.clone(), this.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(if personality { 440. } else { 300. }));
                // (A bot that's on keeps its face.)
                if choices.iter().any(|(.., face)| face.is_some()) {
                    menu = menu.check_at_end();
                }
                for (label, detail, act, checked, disabled, face) in choices {
                    if matches!(act, Act::EditPersonality) {
                        menu = menu.separator();
                    }
                    let this = this.clone();
                    let mut entry = MenuEntry::new(label).checked(checked).disabled(disabled).on_select(move |_, cx| {
                        if !personality || !checked {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        }
                    });
                    if let Some((id, look)) = face {
                        entry = entry.leading(move || face_or_blank(&id, look.as_ref(), kuvo_ui::menu::LEADING_SIDE));
                    }
                    if !detail.is_empty() {
                        entry = if personality { entry.description(detail) } else { entry.detail(detail) };
                    }
                    menu = menu.entry(entry);
                }
                menu
            })
        })
    }

    /// Nothing picked: what the area is for, and the way to a new bot.
    fn empty(&mut self, none: bool, cx: &mut Context<Self>) -> AnyElement {
        let words = if none { format!("There are no bots on {} yet. A bot keeps a job going by itself, and tells you when it needs you.", self.this_box) } else { "Pick a bot to see what it’s doing, or make a new one.".to_owned() };
        let new_bot = Button::new("bots-empty-new", "New Bot").disabled(self.client.gate().is_held()).icon(IconName::Plus).on_click(cx.listener(|this, _, _, cx| this.act(Act::New, cx)));
        div().h(px(480.)).flex().items_center().child(Empty::new("bots-empty", "Bots").icon(IconName::Bots).then(words).action(new_bot).whole()).into_any_element()
    }

    // MARK: Sheets

    fn sheet_content(&mut self, sheet: Sheet, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (subject_id, name) = self.subject().map(|(id, name, _)| (id, name)).unwrap_or_default();
        let (title, width, body, save, danger) = match &sheet {
            Sheet::Personality(_) => (
                "Edit Personality".into(),
                480.,
                div().flex().flex_col().gap(space::S2)
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Name"))
                    .child(div().debug_selector(|| "personality-edit-name".into()).child(self.personality_name.clone()))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Description"))
                    .child(div().debug_selector(|| "personality-edit-description".into()).child(self.personality_description.clone()))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("This changes the personality for every bot that uses it."))
                    .into_any_element(),
                Some("Save"),
                false,
            ),
            Sheet::Look { look } => (format!("{name}’s Avatar"), 440., self.look_picker(look, cx), Some("Save"), false),
            Sheet::Delete => (
                format!("Delete {name}?"),
                440.,
                // What goes with it, and what stays, in the box's words, a line each.
                div()
                    .debug_selector(|| "sheet-deletes".into())
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .children(self.deletes().into_iter().enumerate().map(|(ix, line)| {
                        let (icon, color) = if line.kept { (IconName::Check, c.text_muted) } else { (IconName::Trash, c.text) };
                        div()
                            .debug_selector(move || format!("sheet-delete-{ix}"))
                            .flex()
                            .items_start()
                            .gap(space::S2)
                            .child(div().flex_none().pt(px(1.)).child(Icon::new(icon).color(c.icon)))
                            .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(color).child(line.words))
                    }))
                    .into_any_element(),
                Some("Delete Bot"),
                true,
            ),
        };
        let saving = self.saving;
        // (A delete the box said nothing of isn't offered: its confirm would show nothing.)
        let unsaid = matches!(sheet, Sheet::Delete) && self.deletes().is_empty();
        let go = save.map(|label| {
            let button = Button::new("sheet-save", label).loading(saving).disabled(unsaid)
                .on_click(cx.listener(|this, _, _, cx| this.save_editor(cx)));
            if danger { button.destructive() } else { button.primary() }
        });
        let enter_saves = matches!(sheet, Sheet::Look { .. });
        let card = kuvo_ui::Modal::new(SharedString::from(format!("bot-sheet-card-{:?}-{subject_id}", std::mem::discriminant(&sheet))), title)
            .debug_selector(|| "bot-sheet".into())
            .occlude()
            .track_focus(&self.sheet_focus)
            .when(matches!(sheet, Sheet::Personality(_)), |d| d.tab_group().capture_key_down(cx.listener(|this, event, window, cx| {
                let focus = window.focused(cx);
                if focus_by_tab(event, window, cx) && !this.sheet_focus.contains_focused(window, cx)
                    && let Some(focus) = focus
                {
                    window.focus(&focus, cx);
                }
            })))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" => this.close_editor(cx),
                "enter" if enter_saves && this.sheet_focus.is_focused(window) => this.save_editor(cx),
                _ => {}
            }))
            .w_full()
            .max_h_full()
            .title_selector("sheet-title")
            .child(body)
            .children(self.edit_error.clone().map(|error| kuvo_ui::Notice::said("sheet-error", kuvo_ui::Tone::Error, error)))
            .button(Button::new("sheet-cancel", "Cancel").disabled(saving).on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))))
            .when_some(go, |d, go| d.button(go));
        div()
            .id(SharedString::from(format!("bot-sheet-{:?}-{subject_id}", std::mem::discriminant(&sheet))))
            .w_full()
            .max_w(px(width))
            .max_h_full()
            .flex()
            .flex_col()
            .child(card)
            .animate_in(Direction::FromTop, true)
            .into_any_element()
    }

    /// The looks the box offers: its colours and shapes, with the face as it would be.
    fn look_picker(&mut self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(looks) = self.templates().map(|templates| templates.looks.clone()) else {
            return match &self.templates {
                crate::areas::Reading::Failed(_) => kuvo_ui::CouldntLoad::new("look-picker-failed", "Couldn’t load avatars.")
                    .on_retry(cx.listener(|this, _, _, cx| this.read_offers(cx)))
                    .dense()
                    .into_any_element(),
                _ => kuvo_ui::LoadingLabel::new("look-picker-loading", "Loading avatars…").compact().into_any_element(),
            };
        };
        let label = |words: &'static str| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words);
        let tone = cx.theme().colors.art.bot;
        // The preview is the bot itself (the same creature as its other copies); New Bot's its own.
        let id = self.face_key();
        let colors = looks.colors.iter().map(|color| {
            let on = *color == look.color;
            let (selector, picked) = (format!("look-color-{color}"), color.clone());
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded(radius::PILL)
                .border_2()
                .border_color(if on { c.text } else { gpui::transparent_black() })
                .tab_index(0)
                .focus_visible(|s| s.border_color(c.accent))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.pick_look(Some(&picked), None, cx)))
                .tooltip({
                    let named = crate::queue::marks::color_name(color);
                    move |_, cx| kuvo_ui::menu::Tooltip::new(named.clone()).build(cx)
                })
                .child(div().size(px(22.)).rounded(radius::PILL).bg(kuvo_ui::bot::face_fill(kuvo_ui::bot::Shape::of(&look.shape), color, &tone)))
        });
        let colors: Vec<_> = colors.collect();
        let shapes: Vec<_> = looks
            .shapes
            .iter()
            .map(|shape| {
                let on = *shape == look.shape;
                let (selector, picked) = (format!("look-shape-{shape}"), shape.clone());
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(52.))
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(if on { c.accent } else { c.border })
                    .bg(c.card)
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(c.accent))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_look(None, Some(&picked), cx)))
                    .child(bot_face(&format!("look:{shape}"), &Look { color: look.color.clone(), shape: shape.clone(), face: look.face.clone() }, px(32.)))
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(div().debug_selector(|| "look-preview".into()).flex().justify_center().py(space::S2).child(bot_face(&id, look, px(72.))))
            .child(label("Colour"))
            .child(div().flex().flex_wrap().gap(space::S1).children(colors))
            .child(div().pt(space::S1).child(label("Shape")))
            .child(div().flex().flex_wrap().gap(space::S2).children(shapes))
            .into_any_element()
    }
}

/// A look's face, the creature `id`'s; with none (the box's to pick), a quiet blank of the same size.
fn face_or_blank(id: &str, look: Option<&Look>, size: gpui::Pixels) -> AnyElement {
    match look {
        Some(look) => bot_face(id, look, size),
        None => kuvo_ui::AvatarFrame::blank(size).into_any_element(),
    }
}

/// A model's provider's mark, at `size`, where there's one.
pub(super) fn model_mark(provider: &str, size: IconSize) -> Option<AnyElement> {
    use kuvo_ui::icon::{Mark, provider_mark, provider_mark_color};
    let mark = match provider {
        "anthropic" => Mark::of_service("claude")?,
        _ => {
            let (_, path) = provider_mark(provider)?;
            let mark = Mark::new(path);
            match provider_mark_color(provider) {
                Some(color) => mark.color(color),
                None => mark,
            }
        }
    };
    Some(mark.icon_size(size).into_any_element())
}

pub(super) fn profile_face(id: &str, look: &Look, size: gpui::Pixels) -> AnyElement {
    use kuvo_ui::bot::{Manner, Motion, Shape, State, paint_bot, seed_of};
    let pose = Motion::settled_in(seed_of(id), &look.face, State::Idle, Manner::at(f32::from(size))).pose(f32::from(size));
    let shape = Shape::of(&look.shape);
    let color = look.color.clone();
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            paint_bot(bounds, shape, &color, &pose, &cx.theme().colors.art.bot, window);
        },
    )
    .size(size)
    .into_any_element()
}

impl Render for BotsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if self.client.gate().is_held() {
            return div().id("bots-page").debug_selector(|| "held-area".into()).size_full().bg(c.sidebar);
        }
        if !self.watching_profile_focus {
            self.watching_profile_focus = true;
            for field in ProfileField::INLINE {
                let focus = self.profile_field(field).focus_handle(cx);
                self._subscriptions.push(cx.on_blur(&focus, window, move |this, _, cx| {
                    this.queue_profile(&[field], false, cx);
                }));
            }
        }
        if let Some(focus) = self.wants_focus.take() {
            window.focus(&focus, cx);
        }
        if std::mem::take(&mut self.overview.memory.due) {
            cx.defer_in(window, |this, _, cx| this.read_notes(cx));
        }
        // An older computer can answer after the description field has already taken focus.
        if self.shown == Shown::New && matches!(self.describe, Reading::Ready(None))
            && self.new_describe.focus_handle(cx).is_focused(window)
        {
            window.focus(&self.new_name.focus_handle(cx), cx);
        }
        let loading = self.items.iter().all(|item| matches!(item, Item::Title(_) | Item::End | Item::Note { busy: true, .. }))
            .then(|| self.items.iter().find_map(|item| match item { Item::Note { words, busy: true, .. } => Some(words.clone()), _ => None })).flatten();
        if matches!(self.shown, Shown::New) && let Some(templates) = self.templates().cloned() {
            let page = self.new_page(&templates, cx);
            let sheet = self.sheet().cloned().map(|sheet| {
                let content = self.sheet_content(sheet, cx);
                crate::overlay::sheet("bots-sheet", content, crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_editor(cx)), cx)
            });
            return div()
                .id("bots-page")
                .debug_selector(|| "new-bot-page".into())
                .track_focus(&self.focus)
                .relative()
                .size_full()
                .bg(c.sidebar)
                .child(page)
                .children(sheet);
        }
        let page = match loading {
            Some(words) => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("page-loading", words)).into_any_element(),
            None => {
                let items = list(self.list.clone(), cx.processor(|this, ix, _, cx| this.item(ix, cx))).size_full();
                if matches!(self.overview.tab, super::overview::Tab::Memory | super::overview::Tab::Job) && self.items.contains(&Item::Tabs) {
                    // Its job and its open notes are selected in and copied from, as a conversation is.
                    let (selection, focus, scroller) = (self.selection.clone(), self.text_focus.clone(), self.list.clone());
                    crate::composer::dock::transcript("bot-text-menu", &selection, &focus, items, move |by| scroller.scroll_by(by), cx)
                } else {
                    items.into_any_element()
                }
            }
        };
        let stuck = self.tabs_stuck().then(|| {
            div()
                .id("bot-stuck")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .children(self.stuck_head(cx))
                .child(div().absolute().top_0().left_0().right_0().occlude().bg(c.surface).child(column(self.tabs(cx))))
        });
        let toast = self.toast_shown(cx).map(|toast| div().absolute().bottom(space::S5).left_0().right_0().flex().justify_center().px(space::S8).child(toast));
        let problem = self.problem.clone().map(|problem| {
            div().absolute().top(space::S4).left_0().right_0().flex().justify_center().px(space::S8).child(
                div().max_w(px(PAGE_WIDTH)).w_full().child(
                    Notice::said("bots-problem", NoticeTone::Error, problem)
                        .callout()
                        .trailing(Button::icon_only("bots-problem-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        }))),
                ),
            )
        });
        let sheet = self.sheet().cloned().map(|sheet| {
            let content = self.sheet_content(sheet, cx);
            crate::overlay::sheet("bots-sheet", content, crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_editor(cx)), cx)
        });
        div()
            .id("bots-page")
            .debug_selector(|| if matches!(self.shown, Shown::New) { "new-bot-page".into() } else { "bots-page".into() })
            .track_focus(&self.focus)
            .when(self.overview.tab == super::overview::Tab::Memory && self.can_find(cx), |d| {
                d.key_context("BotNotes").on_action(cx.listener(|this, _: &super::FindNote, _, cx| this.start_finding(cx)))
            })
            .relative()
            .size_full()
            .bg(if self.page_key().is_some() { c.surface } else { c.sidebar })
            .when(self.overview.tab == super::overview::Tab::Memory, |d| d.child(self.measure()))
            .child(page)
            .children(stuck)
            .children(toast)
            .children(problem)
            .children(sheet)
    }
}
