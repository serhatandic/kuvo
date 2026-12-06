//! Draw the bot profile, its settings and sessions, New Bot, and the pickers and confirmation sheets.

use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{
    AnyElement, App, AppContext as _, Context, Focusable as _, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, list,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::{Bot, Look};
use kuvo_box::bots::{WorkSession, WorkState};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu, Tooltip},
    row::{CardCorners as _, card_hairline, card_piece},
    small::{spinner, status_dot},
    theme::{radius, space},
};

use std::{rc::Rc, sync::Arc};

use super::{Act, BotsView, Control, Item, ProfileField, Row, Sheet, Shown, Tone};
use crate::model_picker::{Catalog, ModelPicker};
use crate::areas::bot_face;

/// The widest the page's cards grow (Settings' width).
const PAGE_WIDTH: f32 = 560.;
const ELSEWHERE_AVATAR_SIZE: f32 = 96.;
const PROFILE_LABEL_GAP: gpui::Pixels = space::S1_5;
const PROFILE_FIELD_GAP: gpui::Pixels = space::S4;
const PROFILE_INPUT_PADDING: gpui::Pixels = space::S2;
const PROFILE_INPUT_BORDER: gpui::Pixels = px(1.);

fn name_input_top() -> gpui::Pixels {
    TypeSize::Small.line_height() + PROFILE_LABEL_GAP
}

fn profile_avatar_size() -> gpui::Pixels {
    let input_height = TypeSize::Body.line_height() + (PROFILE_INPUT_PADDING + PROFILE_INPUT_BORDER) * 2.;
    input_height * 2. + PROFILE_FIELD_GAP + name_input_top()
}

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

impl BotsView {
    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let body: AnyElement = match item {
            Item::Title(title) => div().pt(space::S8).pb(space::S2).text_ui(TypeSize::Title).medium().text_color(c.text).child(title).into_any_element(),
            Item::Head(bot) => self.head(&bot, cx),
            Item::ElsewhereHead { key, name, look, line, editable } => {
                let moving = self.move_status(&key, cx);
                div()
                .debug_selector({ let key = key.clone(); move || format!("elsewhere-head-{key}") })
                .pt(space::S8)
                .flex()
                .flex_col()
                .gap(space::S4)
                .when(editable, |d| d.child(self.profile_fields(self.avatar(&key, look.as_ref(), true, false, cx), false, cx)))
                .when(!editable, |d| d
                    .child(div().flex().justify_center().child(self.avatar(&key, look.as_ref(), false, false, cx)))
                    .child(div().text_ui(TypeSize::Title).medium().child(name)))
                .child(moving.unwrap_or_else(|| {
                    // (What it says, for tests: "bot-line-Unfinished · Lives on lab".)
                    let said = format!("bot-line-{line}");
                    div().debug_selector(move || said).text_ui(TypeSize::Small).text_color(c.text_muted).child(line).into_any_element()
                }))
                .into_any_element()
            }
            Item::Notice { key, tone, title, words } => {
                let (icon, color) = match tone {
                    Tone::Waiting => (IconName::Clock, c.icon),
                    Tone::Refused => (IconName::Warning, c.warning),
                };
                div()
                    .pt(space::S4)
                    .child(
                        div()
                            .debug_selector(move || key)
                            .flex()
                            .items_start()
                            .gap(space::S3)
                            .px(space::S5)
                            .py(space::S4)
                            .rounded(radius::POPOVER)
                            .bg(c.card)
                            .shadow(cx.theme().card_shadow())
                            .child(div().pt(px(2.)).child(Icon::new(icon).color(color)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(space::S0_5)
                                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words)),
                            ),
                    )
                    .into_any_element()
            }
            Item::Reminder(reminder) => {
                // (Each row as Still to do draws it: ticked off as the box says it's done.)
                let rows: Vec<AnyElement> = reminder.items.iter().enumerate().map(|(ix, need)| {
                    let act = if need.kind == "key" { Act::ReminderVault } else { Act::ReminderConnect };
                    let state = if need.done() { crate::bot_import::RowState::Done } else { crate::bot_import::RowState::Todo };
                    let button = Button::new(SharedString::from(format!("bot-reminder-{ix}-go")), need.action.clone()).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element();
                    crate::bot_import::todo_row(&format!("bot-reminder-{ix}"), state, need.title.clone().into(), None, Some(button), cx)
                }).collect();
                div()
                    .pt(space::S4)
                    .child(
                        div()
                            .debug_selector(|| "bot-reminder".into())
                            .flex()
                            .items_start()
                            .gap(space::S3)
                            .px(space::S5)
                            .py(space::S4)
                            .rounded(radius::POPOVER)
                            .bg(c.card)
                            .shadow(cx.theme().card_shadow())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().pb(space::S1).text_ui(TypeSize::Body).medium().text_color(c.text).child(reminder.title.clone()))
                                    .children(rows),
                            )
                            .child(div().debug_selector(|| "bot-reminder-dismiss".into()).child(Button::icon_only("bot-reminder-dismiss", IconName::Close, "Dismiss").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.act(Act::DismissReminder, cx))))),
                    )
                    .into_any_element()
            }
            Item::Group(label) => {
                let selector = format!("bot-group-{label}");
                div()
                    .pt(if matches!(self.shown, Shown::Bot(_)) { space::S6 + space::S1 } else { space::S5 })
                    .pb(space::S2)
                    .child(div().debug_selector(move || selector)
                        .text_ui(TypeSize::Small)
                        .text_color(c.text_muted)
                        .child(label))
                    .into_any_element()
            }
            Item::Row { row, first, last } => self.profile_row(*row, first, last, cx),
            Item::Session { session, project, ago, first, last } => self.session(session, project, ago, first, last, cx),
            Item::More { count } => card_piece(false, true, cx)
                .child(div().id("work-more")
                    .debug_selector(|| "work-more".into())
                    .px(space::S4)
                    .py(space::S3)
                    .card_corners(false, true)
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .child(format!("Show all {count}"))
                    .on_click(cx.listener(|this, _, _, cx| this.act(Act::ShowAll, cx))))
                .into_any_element(),
            Item::Note { key, words, busy: true } => kuvo_ui::small::LoadingLabel::new(gpui::SharedString::from(key), words).into_any_element(),
            Item::Note { key, words, busy } => div()
                .debug_selector(move || key)
                .pt(space::S2)
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .children(busy.then(|| div().pt(px(3.)).child(spinner("bots-reading", IconSize::Nav, c.text_muted))))
                .child(div().flex_1().min_w_0().child(words))
                .into_any_element(),
            Item::Empty { none } => self.empty(none, cx),
            Item::End => div().h(space::S10).into_any_element(),
        };
        // Each item in a column as wide as a page's cards, in the middle.
        div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body)).into_any_element()
    }

    fn head(&self, bot: &Bot, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "bot-head".into())
            .pt(space::S8)
            .child(self.profile_fields(self.avatar(&bot.id, Some(&bot.look), true, true, cx), true, cx))
            .children(self.move_status(&bot.id, cx).map(|status| div().pt(space::S2).child(status)))
            .into_any_element()
    }

    fn move_status(&self, bot: &str, cx: &App) -> Option<AnyElement> {
        let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
        self.moves.as_ref()?.read(cx).row_status(&target, cx)
    }

    fn focused_profile_field(&self, window: &Window, cx: &App) -> Option<ProfileField> {
        ProfileField::ALL.into_iter().find(|&field| self.profile_field(field).focus_handle(cx).is_focused(window))
    }

    fn profile_fields(&self, avatar: AnyElement, has_job: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let field = |label, key: &'static str, input| {
            div().flex().flex_col().gap(PROFILE_LABEL_GAP)
                .child(div().debug_selector(move || format!("{key}-label")).text_ui(TypeSize::Small).text_color(c.text_muted).child(label))
                .child(div().debug_selector(move || key.into())
                    .rounded(radius::NAV).border_1().border_color(c.border_strong)
                    .bg(c.surface).px(space::S3).py(PROFILE_INPUT_PADDING)
                    .child(input))
        };
        let errors = self.profile_errors().map(str::to_owned).collect::<Vec<_>>();
        div()
            .id("bot-profile-fields")
            .flex()
            .flex_col()
            .gap(space::S6)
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
                } else if event.keystroke.key == "enter" && event.keystroke.modifiers.platform
                    && focused == Some(ProfileField::Instructions)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.queue_profile(&[ProfileField::Instructions], true, cx);
                }
            }))
            .child(div().flex().items_center()
                .when(has_job, |d| d.items_start().gap(space::S6))
                .when(!has_job, |d| d.gap(space::S4))
                .child(div().flex_none().when(has_job, |d| d.pt(name_input_top())).child(avatar))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(PROFILE_FIELD_GAP)
                    .child(field("Name", "bot-name-field", self.name.clone()))
                    .when(has_job, |d| d.child(field("Job", "bot-job-line", self.line.clone())))))
            .when(has_job, |d| d.child(field("Instructions", "bot-job-details", self.details.clone())))
            .when(!errors.is_empty() && self.sheet().is_none(), |d| {
                d.child(div().debug_selector(|| "bot-edit-error".into())
                    .flex().flex_col()
                    .children(errors.into_iter().map(|error| {
                        let selector = format!("bot-edit-error-{error}");
                        kuvo_ui::Notice::said(selector, kuvo_ui::Tone::Error, error)
                    })))
            })
            .into_any_element()
    }

    fn avatar(&self, id: &str, look: Option<&Look>, editable: bool, profile: bool, cx: &mut Context<Self>) -> AnyElement {
        let size = if profile { profile_avatar_size() } else { px(ELSEWHERE_AVATAR_SIZE) };
        let avatar = match (profile, look) {
            (true, Some(look)) => profile_face(id, look, size),
            _ => face_or_blank(id, look, size, cx),
        };
        let ready = self.templates().is_some();
        let can_edit = editable && ready && (look.is_some() || self.first_look().is_some()) && self.can_open_editor();
        let c = cx.theme().colors.clone();
        div()
            .id("bot-avatar")
            .relative()
            .flex_none()
            .size(size)
            .rounded(radius::PILL)
            .child(avatar)
            .when(editable && !ready, |d| {
                let words = match self.templates {
                    crate::areas::Reading::Failed(_) => "Couldn’t load avatars. Reopen this page to try again.",
                    _ => "Loading avatars…",
                };
                d.tooltip(move |_, cx| Tooltip::new(words).build(cx))
            })
            .when(can_edit, |d| d
                .debug_selector(|| "bot-avatar-edit".into())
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
                    .size(px(28.))
                    .rounded(radius::PILL)
                    .border_2()
                    .border_color(c.sidebar)
                    .bg(c.card)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Pencil).size(IconSize::Nav).color(c.icon))))
            .into_any_element()
    }

    #[cfg(feature = "shots")]
    pub fn avatar_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let head = self.list.bounds_for_item(0)?;
        let half = profile_avatar_size() / 2.;
        Some(gpui::point(
            head.left() + space::S8.max((head.size.width - px(PAGE_WIDTH)) / 2.) + half,
            head.top() + space::S8 + name_input_top() + half,
        ))
    }

    #[cfg(feature = "shots")]
    pub fn personality_menu_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let ix = self.items.iter().position(|item| matches!(item, Item::Row { row, .. } if row.key == "bot-personality"))?;
        Some(self.list.bounds_for_item(ix)?.center())
    }

    #[cfg(feature = "shots")]
    pub fn delete_row_center(&self) -> Option<gpui::Point<gpui::Pixels>> {
        let ix = self.items.iter().position(|item| matches!(item, Item::Row { row, .. } if row.key == "bot-delete"))?;
        Some(self.list.bounds_for_item(ix)?.center())
    }

    #[cfg(feature = "shots")]
    pub fn scroll_to_end(&self) {
        self.list.scroll_to_end();
    }

    fn profile_row(&mut self, row: Row, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, title, detail, control } = row;
        let danger = key == "bot-delete";
        let content = match control {
            Control::Delete => {
                let ready = self.can_open_editor();
                self.navigation_row(&key, "bot-delete-button", title, detail, None, ready, (first, last), cx)
                    .when(ready, |d| d.tab_index(0).on_click(cx.listener(|this, _, _, cx| this.act(Act::Delete, cx))))
                    .into_any_element()
            }
            control @ (Control::Menu { .. } | Control::Model { .. }) => {
                self.control(&key, control, Some((title, detail, first, last)), cx)
            }
            other => {
                let value = self.control(&key, other, None, cx);
                self.navigation_row(&key, &key, title, detail, Some(value), false, (first, last), cx).into_any_element()
            }
        };
        card_piece(first, last, cx)
            .when(danger, |d| d.mt(space::S5))
            .child(content)
            .when(!last, |d| d.child(card_hairline(space::S4, cx)))
            .into_any_element()
    }

    /// A row of a bot's card, its full width (`edges`: whether it's the card's first and last row,
    /// for the corners its hover takes).
    #[allow(clippy::too_many_arguments)]
    fn navigation_row(&self, key: &str, selector: &str, title: String, detail: String, value: Option<AnyElement>, opens: bool, (first, last): (bool, bool), cx: &App) -> gpui::Stateful<gpui::Div> {
        let c = &cx.theme().colors;
        let icon = match key {
            "bot-model" => IconName::Bot,
            "bot-personality" => IconName::Sparkle,
            "bot-lives" | "new-runs-on" => IconName::Computer,
            "bot-works" => IconName::Folder,
            "bot-delete" => IconName::Trash,
            _ => IconName::Settings,
        };
        let provider_mark = (key == "bot-model").then(|| self.bot()?.model.as_ref())
            .flatten()
            .and_then(|model| Some((model.provider_id.clone(), model_mark(&model.provider_id, IconSize::Medium)?)));
        let danger = key == "bot-delete";
        let color = if danger { c.danger } else { c.text };
        let leading = match provider_mark {
            Some((provider, mark)) => div().debug_selector(move || format!("bot-model-provider-{provider}")).child(mark).into_any_element(),
            None => Icon::new(icon).color(if danger { c.danger } else { c.icon }).into_any_element(),
        };
        let selector = selector.to_owned();
        let detail_selector = format!("{key}-detail");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .min_h(px(44.))
            .px(space::S4)
            .py(space::S2)
            .card_corners(first, last)
            .when(opens, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).focus_visible(|s| s.bg(c.hover)))
            .child(div().flex_none().child(leading))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5)
                .child(div().text_ui(TypeSize::Body).text_color(color).child(title))
                .when(!detail.is_empty(), |d| d.child(div().debug_selector(move || detail_selector)
                    .text_ui(TypeSize::Small).text_color(c.text_muted).child(detail))))
            .children(value.map(|value| div().min_w_0().max_w(gpui::relative(0.60)).text_ui(TypeSize::Body).text_color(c.text_muted).child(value)))
            .when(opens, |d| d.child(div().flex_none().child(Icon::new(IconName::ChevronRight).color(c.icon))))
    }

    fn control(&mut self, key: &str, control: Control, navigation: Option<(String, String, bool, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        match control {
            Control::Delete => Button::new("bot-delete-button", "Delete…")
                .disabled(!self.can_open_editor())
                .on_click(cx.listener(|this, _, _, cx| this.act(Act::Delete, cx)))
                .into_any_element(),
            Control::Text(words) => {
                let selector = format!("{key}-value");
                div().debug_selector(move || selector).truncate().text_ui(TypeSize::Body).text_color(c.text_muted).child(words).into_any_element()
            }
            Control::Busy(words) => {
                // Dependencies can arrive separately. The sessions note owns progress while
                // present; otherwise only the first pending control says that we're reading.
                if words.starts_with("Loading") && self.loading_control.as_deref() != Some(key) {
                    div().h(px(24.)).into_any_element()
                } else {
                    kuvo_ui::small::LoadingLabel::new(SharedString::from(format!("{key}-busy")), words).compact().into_any_element()
                }
            },
            Control::MoveTo { bot, computer, source } => {
                let target = kuvo_box::moves::Target::new(kuvo_box::moves::Kind::Bot, bot);
                let picker = match &self.moves {
                    Some(moves) => crate::moves::MovesView::settings_picker(moves, "bot-computer", computer, target, source, cx),
                    None => div().text_ui(TypeSize::Body).text_color(c.text_muted).child(computer).into_any_element(),
                };
                div().debug_selector(|| "bot-computer".into()).child(picker).into_any_element()
            }
            Control::Model { shown, current, new } => {
                let open = self.model_opener(current, new, cx);
                if let Some((title, detail, first, last)) = navigation {
                    let value = div().truncate().debug_selector({
                        let shown = shown.clone();
                        move || format!("bot-model-value-{shown}")
                    }).child(shown);
                    let trigger = self.navigation_row(key, &format!("{key}-menu"), title, detail, Some(value.into_any_element()), true, (first, last), cx);
                    PopoverMenu::view(SharedString::from(format!("{key}-popover")), trigger, open).fill().align_right().into_any_element()
                } else {
                    crate::model_picker::setting_button(key, shown, open, cx)
                }
            }
            Control::Menu { shown, choices, personality } => {
                // (A menu is a row of a bot's card, its whole width.)
                let Some((title, detail, first, last)) = navigation else { return div().truncate().child(shown).into_any_element() };
                let id = SharedString::from(format!("{key}-menu"));
                let value = div().truncate().child(shown).into_any_element();
                let trigger = self.navigation_row(key, &id, title, detail, Some(value), true, (first, last), cx);
                self.menu_popover(SharedString::from(format!("{key}-popover")), trigger, choices, personality, cx).align_right().fill().into_any_element()
            }
        }
    }

    /// What opens the model picker: on a bot, its model and effort; on New Bot (`new`: what its
    /// first choice, the box's, says), the model it's made with.
    pub(super) fn model_opener(&self, current: Option<kuvo_box::typed::ModelRef>, new: Option<(String, String)>, cx: &mut Context<Self>) -> impl Fn(&mut Window, &mut App) -> gpui::Entity<ModelPicker> + 'static {
        let (this, kept) = (cx.entity().downgrade(), cx.entity().downgrade());
        let client = self.client().clone();
        let view = this.clone();
        let on_effort: crate::model_picker::OnEffort = Rc::new(move |picked, _, cx| {
            view.update(cx, |view, cx| view.act(Act::SetEffort(picked), cx)).ok();
        });
        move |window: &mut Window, cx: &mut App| {
            // (What the box last said, read as it opens rather than copied as it's drawn.)
            let offered = this.upgrade().and_then(|view| view.read(cx).offered_models().cloned()).unwrap_or_default();
            let mut catalog = Catalog::new(&offered, |_| true);
            let is_new = new.is_some();
            if let Some((title, line)) = new.clone() {
                // (Its row has the mark of the model the box starts a bot on.)
                let starting = this.upgrade().and_then(|view| view.read(cx).templates().and_then(|templates| templates.starting().cloned()));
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
                .reasoning((!is_new).then(|| on_effort.clone()), true)
                .refresh_when_opened(Some(offered), crate::model_picker::RefreshModels::Offered { folder: None, session: None, side: None }, window, cx)
                .on_starred(Rc::new(move |starred, cx| {
                    kept.update(cx, |this, _| this.keep_starred(starred)).ok();
                }))
            })
        }
    }

    /// A menu of `choices` (each one's name, a line under it, what it does, whether it's on) under
    /// `trigger`, made only as it opens. A personality's line is its whole description. (An away
    /// computer in Runs on is listed, and can't be picked.)
    pub(super) fn menu_popover(&self, popover: SharedString, trigger: impl IntoElement, choices: Vec<(String, String, Act, bool)>, personality: bool, cx: &mut Context<Self>) -> PopoverMenu {
        let this = cx.entity().downgrade();
        let choices: Vec<_> = choices.into_iter().map(|(label, detail, act, checked)| {
            let disabled = self.unpickable(&act);
            (label, detail, act, checked, disabled)
        }).collect();
        PopoverMenu::new(popover, trigger, move |_, cx| {
            let (choices, this) = (choices.clone(), this.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(if personality { 440. } else { 300. }));
                for (label, detail, act, checked, disabled) in choices {
                    if matches!(act, Act::EditPersonality) {
                        menu = menu.separator();
                    }
                    let this = this.clone();
                    let mut entry = MenuEntry::new(label).checked(checked).disabled(disabled).on_select(move |_, cx| {
                        if !personality || !checked {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        }
                    });
                    if !detail.is_empty() {
                        entry = if personality { entry.description(detail) } else { entry.detail(detail) };
                    }
                    menu = menu.entry(entry);
                }
                menu
            })
        })
    }

    /// One of its sessions: how it stands, its title and project, when it started; it opens there.
    fn session(&mut self, session: WorkSession, project: String, ago: String, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = session.session.clone();
        let mark: AnyElement = match session.state {
            WorkState::Working => {
                let selector = format!("work-working-{id}");
                div().debug_selector(move || selector).child(spinner(SharedString::from(format!("work-spin-{id}")), IconSize::Nav, c.text_muted)).into_any_element()
            }
            WorkState::Asking => {
                let selector = format!("work-asking-{id}");
                div().debug_selector(move || selector).flex().items_center().justify_center().size(px(16.)).child(status_dot(c.accent)).into_any_element()
            }
            WorkState::Failed => Icon::new(IconName::Warning).color(c.warning).into_any_element(),
            WorkState::Finished => Icon::new(IconName::Check).color(c.icon).into_any_element(),
            WorkState::Stopped | WorkState::Idle | WorkState::Other => Icon::new(IconName::Message).color(c.icon).into_any_element(),
        };
        let (line, waiting) = super::session_line(&project, session.state);
        let title = session.title.clone().filter(|title| !title.trim().is_empty()).unwrap_or_else(|| "New Session".into());
        let (selector, line_selector) = (format!("work-{id}"), format!("work-{id}-line"));
        // (What its time says, for tests.)
        let ago_selector = format!("work-{id}-ago-{ago}");
        let row = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .w_full()
            .px(space::S4)
            .card_corners(first, last)
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(c.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.act(Act::OpenSession(id.clone()), cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .py(space::S3)
                    .child(div().flex().flex_none().items_center().justify_center().size(px(20.)).child(mark))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_ui(TypeSize::Body).text_color(c.text).child(title))
                            .when(!line.is_empty(), |d| d.child(div().debug_selector(move || line_selector).truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::status_words(line, waiting, cx)))),
                    )
                    .child(div().flex_none().debug_selector(move || ago_selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(ago))
                    .child(Icon::new(IconName::ChevronRight).color(c.icon)),
            );
        card_piece(first, last, cx)
            .child(row)
            .when(!last, |d| d.child(card_hairline(space::S4, cx)))
            .into_any_element()
    }

    /// Nothing picked: what the area is for, and the way to a new bot.
    fn empty(&mut self, none: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let words = if none { format!("There are no bots on {} yet. A bot keeps a job going by itself, and tells you when it needs you.", self.this_box) } else { "Pick a bot to see what it’s doing, or make a new one.".to_owned() };
        div()
            .debug_selector(|| "bots-empty".into())
            .h(px(480.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(space::S3)
            .child(div().flex().items_center().justify_center().size(px(48.)).rounded(radius::PILL).bg(c.sunken).child(Icon::new(IconName::Bots).size(IconSize::Card).color(c.icon)))
            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Bots"))
            .child(div().max_w(px(420.)).text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(words))
            .child(div().pt(space::S2).child(Button::new("bots-empty-new", "New Bot").disabled(self.client.gate().is_held()).icon(IconName::Plus).on_click(cx.listener(|this, _, _, cx| this.act(Act::New, cx)))))
            .into_any_element()
    }

    // MARK: Sheets

    fn sheet_content(&mut self, sheet: Sheet, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let (subject_id, name) = self.subject().map(|(id, name, _)| (id, name)).unwrap_or_default();
        let (title, width, body, save, danger) = match &sheet {
            Sheet::Personality(_) => (
                "Edit personality".into(),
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
            Sheet::Look { look } => (format!("{name}’s avatar"), 440., self.look_picker(look, cx), Some("Save"), false),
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
        div()
            .id(SharedString::from(format!("bot-sheet-{:?}-{subject_id}", std::mem::discriminant(&sheet))))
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
            .max_w(px(width))
            .max_h_full()
            .flex()
            .flex_col()
            .gap(space::S3)
            .p(space::S6)
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .child(div().debug_selector(|| "sheet-title".into()).text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
            .child(body)
            .children(self.edit_error.clone().map(|error| kuvo_ui::Notice::said("sheet-error", kuvo_ui::Tone::Error, error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .pt(space::S2)
                    .child(Button::new("sheet-cancel", "Cancel").disabled(saving).on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))))
                    .children(go),
            )
            .animate_in(Direction::FromTop, true)
            .into_any_element()
    }

    /// The looks the box offers: its colours and shapes, with the face as it would be.
    fn look_picker(&mut self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(looks) = self.templates().map(|templates| templates.looks.clone()) else {
            let words = match &self.templates {
                crate::areas::Reading::Failed(_) => "Couldn’t load avatars. Reopen this page to try again.".to_owned(),
                _ => "Loading…".to_owned(),
            };
            return div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element();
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
                .child(div().size(px(22.)).rounded(radius::PILL).bg(kuvo_ui::bot::swatch(color, &tone)))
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
fn face_or_blank(id: &str, look: Option<&Look>, size: gpui::Pixels, cx: &App) -> AnyElement {
    match look {
        Some(look) => bot_face(id, look, size),
        None => div().flex().flex_none().items_center().justify_center().size(size).rounded(radius::PILL).bg(cx.theme().colors.sunken).child(Icon::new(IconName::Bot).color(cx.theme().colors.icon)).into_any_element(),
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
    use kuvo_ui::bot::{Motion, Shape, State, paint::paint_profile_bot, seed_of};
    let pose = Motion::settled_in(seed_of(id), &look.face, State::Idle).pose(f32::from(size));
    let shape = Shape::of(&look.shape);
    let color = look.color.clone();
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            paint_profile_bot(bounds, shape, &color, &pose, &cx.theme().colors.art.bot, window);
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
            for field in ProfileField::ALL {
                let focus = self.profile_field(field).focus_handle(cx);
                self._subscriptions.push(cx.on_blur(&focus, window, move |this, _, cx| {
                    this.queue_profile(&[field], false, cx);
                }));
            }
        }
        if let Some(focus) = self.wants_focus.take() {
            window.focus(&focus, cx);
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
            None => list(self.list.clone(), cx.processor(|this, ix, _, cx| this.item(ix, cx))).size_full().into_any_element(),
        };
        let problem = self.problem.clone().map(|problem| {
            div().absolute().top(space::S4).left_0().right_0().flex().justify_center().px(space::S8).child(
                div()
                    .debug_selector(|| "bots-problem".into())
                    .max_w(px(PAGE_WIDTH))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .px(space::S4)
                    .py(space::S3)
                    .rounded(radius::NAV)
                    .bg(c.card)
                    .border_1()
                    .border_color(c.danger)
                    .shadow(cx.theme().card_shadow())
                    .child(Icon::new(IconName::Warning).color(c.danger))
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(problem))
                    .child(Button::icon_only("bots-problem-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        this.problem = None;
                        cx.notify();
                    }))),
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
            .relative()
            .size_full()
            .bg(c.sidebar)
            .child(page)
            .children(problem)
            .children(sheet)
    }
}
