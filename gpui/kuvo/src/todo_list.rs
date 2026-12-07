//! A conversation's to-do list, drawn as its box says it (`kuvo_box::todo_list`): the live dock
//! over the composer, and the one row it folds to in the transcript. Every agent's list looks the
//! same: three marks (a dashed circle still to do, a spinner under way, a filled check done, its
//! words dimmed, never struck through). The rows are drawn by [`rows`] alone, for anywhere a list
//! shows (Chief's checklist in a message, later).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Pixels, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::todo_list::{Item, Plan, State};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRow, TypeSize,
    menu::Tooltip,
    small::{spinner, todo_mark},
    theme::{radius, space},
};

/// A row's height: every row the same, so an update changes a list in place.
pub const ROW_HEIGHT: f32 = 24.;
/// How tall the open dock's scrollable list grows: five full rows plus half of a sixth, so five or
/// fewer items fit whole and longer lists show a cut row alongside the fade and scrollbar.
pub const DOCK_MAX_HEIGHT: f32 = ROW_HEIGHT * 5.5;
/// The marks' size, in the 16 px slot the transcript's steps lead with.
const MARK: f32 = 14.;

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type HoverHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type KeyHandler = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

/// The dock's interactive state and callbacks, owned by its conversation view.
pub struct DockState<'a> {
    pub scroll: &'a ScrollHandle,
    pub focus: &'a FocusHandle,
    pub collapsed: bool,
    pub toggle: Handler,
    pub dismiss: Option<Handler>,
    pub on_hover: HoverHandler,
    pub on_key: KeyHandler,
}

/// The first item currently running, if any.
pub fn running_index(plan: &Plan) -> Option<usize> {
    plan.items.iter().position(|item| item.state == State::InProgress)
}

/// The item to keep in view: the running item, or the first open item when nothing is running.
pub fn focus_index(plan: &Plan) -> usize {
    running_index(plan)
        .or_else(|| plan.items.iter().position(|item| item.state != State::Done))
        .unwrap_or(0)
}

/// Maximum vertical scroll distance for a list of `count` items inside the dock.
pub fn max_scroll(count: usize) -> f32 {
    ((count as f32 * ROW_HEIGHT) - DOCK_MAX_HEIGHT).max(0.)
}

/// The scroll offset (`<= 0`) that places the running item in view with the done item before it.
pub fn follow_offset(plan: &Plan) -> Pixels {
    let anchor = focus_index(plan).saturating_sub(1);
    let y = (anchor as f32 * ROW_HEIGHT).min(max_scroll(plan.items.len()));
    px(-y)
}

/// An item's mark.
pub fn mark(key: &str, state: State, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    match state {
        State::InProgress => spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted).into_any_element(),
        State::Done => todo_mark(true, px(MARK), c.text_faint, c.surface).into_any_element(),
        State::Pending | State::Unknown => todo_mark(false, px(MARK), c.text_faint, c.surface).into_any_element(),
    }
}

/// Each of `items` as its row: its mark, and its words (what it's doing, while it's under way;
/// dimmed once done; a blocked one's `blocked` after them). `key` names them for tests
/// (`<key>-item-<n>`). A truncated title shows whole on hover.
pub fn rows(key: &str, items: &[Item], blocked: &str, cx: &App) -> Vec<AnyElement> {
    let c = &cx.theme().colors;
    items
        .iter()
        .enumerate()
        .map(|(n, item)| {
            let id = format!("{key}-item-{n}");
            let (words, color) = match item.state {
                State::InProgress => (item.active.clone(), c.text),
                State::Done => (item.title.clone(), c.text_faint),
                State::Pending | State::Unknown => (item.title.clone(), c.text_muted),
            };
            let is_blocked = item.blocked && item.state != State::Done;
            let full: SharedString = if is_blocked {
                format!("{words} {blocked}").into()
            } else {
                words.clone().into()
            };
            let mut row = TextRow::truncated(SharedString::from(id.clone()), words)
                .hug()
                .debug_selector(id.clone())
                .gap(space::S2)
                .text_size(TypeSize::Small)
                .text_color(color)
                .leading_slot(px(16.), mark(&id, item.state, cx));
            if is_blocked {
                row = row.extra(blocked.to_owned(), Some(c.text_faint));
            }
            row.into_div(cx)
                .flex_none()
                .h(px(ROW_HEIGHT))
                .tooltip(move |_, cx| Tooltip::new(full.clone()).build(cx))
                .into_any_element()
        })
        .collect()
}

/// The live dock over the composer: its header (how far it is, and what it's doing; a click, or
/// ⌘⇧T, folds it to that one line), and every item in a scrollable list of fixed max height.
/// `dismiss`: the quiet ×, where its box offers it (its turn ended with items open).
pub fn dock(plan: &Plan, state: DockState<'_>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let dock_bg = c.surface.blend(c.sunken.opacity(0.45));
    let header_toggle = state.toggle.clone();
    let header_key_toggle = state.toggle.clone();
    let dismiss_words = plan.dismiss.clone();
    let header_title: SharedString = plan.title.clone().into();
    let lead = if plan.ended {
        todo_mark(true, px(MARK), c.text_faint, c.surface).into_any_element()
    } else {
        Icon::new(IconName::List).size(IconSize::Nav).color(c.text_faint).into_any_element()
    };
    let accent = c.accent;
    let header = div()
        .id("plan-dock-header")
        .debug_selector(|| "plan-dock-header".into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(space::S2)
        .h(px(ROW_HEIGHT + 4.))
        .px(space::S2)
        .rounded(radius::NAV)
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| s.bg(c.hover))
        .focus_visible(move |s| s.border_color(accent).bg(c.hover))
        .on_click(move |_: &ClickEvent, window, cx| header_toggle(window, cx))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if !event.keystroke.modifiers.modified() && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                header_key_toggle(window, cx);
            }
        })
        .child(div().flex().flex_none().w(px(16.)).justify_center().child(lead))
        .child(
            div()
                .id("plan-dock-title")
                .debug_selector(|| "plan-dock-title".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ui(TypeSize::Small)
                .medium()
                .text_color(c.text_muted)
                .tooltip(move |_, cx| Tooltip::new(header_title.clone()).build(cx))
                .child(plan.title.clone()),
        )
        .children(state.dismiss.map(|dismiss| {
            div().flex_none().debug_selector(|| "plan-dock-dismiss".into()).child(
                Button::icon_only("plan-dock-dismiss", IconName::Close, SharedString::from(dismiss_words.clone()))
                    .ghost()
                    .quiet()
                    .size(ButtonSize::Small)
                    .icon_size(IconSize::Nav)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        dismiss(window, cx)
                    }),
            )
        }))
        .child(
            Icon::new(if state.collapsed { IconName::ChevronUp } else { IconName::ChevronDown })
                .size(IconSize::Nav)
                .color(c.text_faint),
        );

    let collapsed = state.collapsed;
    let on_hover = state.on_hover;
    let content_height = plan.items.len() as f32 * ROW_HEIGHT;
    let max_y = max_scroll(plan.items.len());
    let scrollable = max_y > 0.5;
    let scrolled_y = (-f32::from(state.scroll.offset().y)).clamp(0., max_y);
    let more_above = scrollable && scrolled_y > 1.;
    let more_below = scrollable && (max_y - scrolled_y) > 1.;
    let list_focus = state.focus.clone();
    let click_focus = state.focus.clone();
    let on_key = state.on_key;

    div()
        .id("plan-dock")
        .debug_selector(move || if collapsed { "plan-dock-collapsed".into() } else { "plan-dock".into() })
        .occlude()
        .on_hover(move |hovered, window, cx| on_hover(*hovered, window, cx))
        .w_full()
        .flex()
        .flex_col()
        .px(space::S1)
        .pt(space::S1)
        .pb(space::S4)
        .mb(-space::S3)
        .rounded_t(radius::CARD)
        .bg(dock_bg)
        .border_1()
        .border_color(c.border)
        .child(header)
        .when(!collapsed, |dock| {
            let track_pad = 4.0_f32;
            let track_h = (DOCK_MAX_HEIGHT - track_pad * 2.).max(1.);
            let thumb_h = ((DOCK_MAX_HEIGHT / content_height.max(1.)) * track_h).clamp(20., track_h);
            let progress = if max_y > 0. { (scrolled_y / max_y).clamp(0., 1.) } else { 0. };
            let thumb_top = track_pad + progress * (track_h - thumb_h);

            dock.child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("plan-dock-list")
                            .debug_selector(|| "plan-dock-list".into())
                            .track_scroll(state.scroll)
                            .track_focus(&list_focus)
                            .when(scrollable, |d| d.tab_index(0))
                            .rounded(radius::SMALL)
                            .border_l_2()
                            .border_color(gpui::transparent_black())
                            .focus_visible(move |s| s.border_color(accent))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                window.focus(&click_focus, cx);
                            })
                            .on_key_down(move |event, window, cx| on_key(event, window, cx))
                            .max_h(px(DOCK_MAX_HEIGHT))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .pl(px(6.))
                            .pr(if scrollable { space::S3 } else { space::S2 })
                            .children(rows("plan-dock", &plan.items, &plan.blocked_word, cx)),
                    )
                    .when(more_above, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "plan-dock-fade-top".into())
                                .absolute()
                                .left_0()
                                .right(px(8.))
                                .top_0()
                                .h(px(16.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(dock_bg, 0.),
                                    gpui::linear_color_stop(dock_bg.opacity(0.), 1.),
                                )),
                        )
                    })
                    .when(more_below, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "plan-dock-fade-bottom".into())
                                .absolute()
                                .left_0()
                                .right(px(8.))
                                .bottom_0()
                                .h(px(22.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(dock_bg.opacity(0.), 0.),
                                    gpui::linear_color_stop(dock_bg, 1.),
                                )),
                        )
                    })
                    .when(scrollable, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "plan-dock-scrollbar".into())
                                .absolute()
                                .top(px(thumb_top))
                                .right(px(2.))
                                .w(px(4.))
                                .h(px(thumb_h))
                                .rounded_full()
                                .bg(c.text_faint.opacity(0.45)),
                        )
                    }),
            )
        })
        .into_any_element()
}

/// The list folded into the transcript: one line ("✓ Plan · 5 of 5 done ▸") that opens to every
/// item, as a group of steps does.
pub fn row(key: &str, plan: &Plan, opened: bool, toggle: Handler, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = SharedString::from(format!("plan-row-{key}"));
    let line = TextRow::truncated(id.clone(), plan.row.clone())
        .hug()
        .debug_selector(id.to_string())
        .gap(space::S1_5)
        .text_size(TypeSize::Small)
        .text_color(c.text_muted)
        .leading_slot(px(16.), todo_mark(plan.ended, px(MARK), c.text_faint, c.surface))
        .trailing(Icon::new(if opened { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Nav).color(c.text_faint))
        .into_div(cx)
        .cursor_pointer()
        .hover(|s| s.opacity(0.8))
        .on_click(move |_, window, cx| toggle(window, cx));
    let list = opened.then(|| {
        div()
            .min_w_0()
            .ml(px(7.))
            .pl(space::S3)
            .border_l_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .children(rows(&format!("plan-row-{key}"), &plan.items, &plan.blocked_word, cx))
    });
    div().w_full().min_w_0().flex().flex_col().gap(px(4.)).child(line).children(list).into_any_element()
}
