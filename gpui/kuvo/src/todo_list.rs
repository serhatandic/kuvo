//! A conversation's to-do list, drawn as its box says it (`kuvo_box::todo_list`): the live dock
//! over the composer, and the one row it folds to in the transcript. Every agent's list looks the
//! same: three marks (a dashed circle still to do, a spinner under way, a filled check done, its
//! words dimmed, never struck through). The rows are drawn by [`rows`] alone, for anywhere a list
//! shows (Chief's checklist in a message, later).

use gpui::{AnyElement, App, ClickEvent, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::todo_list::{Item, Plan, State};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRow, TypeSize,
    small::{spinner, todo_mark},
    theme::{radius, space},
};

/// A row's height: every row the same, so an update changes a list in place.
pub const ROW_HEIGHT: f32 = 24.;
/// The marks' size, in the 16 px slot the transcript's steps lead with.
const MARK: f32 = 14.;

type Handler = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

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
/// (`<key>-item-<n>`).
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
            let mut row = TextRow::truncated(SharedString::from(id.clone()), words)
                .hug()
                .debug_selector(id.clone())
                .gap(space::S2)
                .text_size(TypeSize::Small)
                .text_color(color)
                .leading_slot(px(16.), mark(&id, item.state, cx));
            if item.blocked && item.state != State::Done {
                row = row.extra(blocked.to_owned(), Some(c.text_faint));
            }
            row.into_div(cx).h(px(ROW_HEIGHT)).into_any_element()
        })
        .collect()
}

/// The live dock over the composer: its header (how far it is, and what it's doing; a click, or
/// ⌘⇧T, folds it to that one line), its rows, and the line for the rest. `dismiss`: the quiet ×,
/// where its box offers it (its turn ended with items open). `ending`: shown a moment after every
/// item is done, before it folds into the transcript.
pub fn dock(plan: &Plan, collapsed: bool, toggle: Handler, dismiss: Option<Handler>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let header_toggle = toggle.clone();
    let dismiss_words = plan.dismiss.clone();
    let lead = if plan.ended {
        todo_mark(true, px(MARK), c.text_faint, c.surface).into_any_element()
    } else {
        Icon::new(IconName::List).size(IconSize::Nav).color(c.text_faint).into_any_element()
    };
    let header = div()
        .id("plan-dock-header")
        .debug_selector(|| "plan-dock-header".into())
        .flex()
        .items_center()
        .gap(space::S2)
        .h(px(ROW_HEIGHT + 4.))
        .px(space::S2)
        .rounded(radius::NAV)
        .cursor_pointer()
        .hover(|s| s.bg(c.hover))
        .on_click(move |_: &ClickEvent, window, cx| header_toggle(window, cx))
        .child(div().flex().flex_none().w(px(16.)).justify_center().child(lead))
        .child(
            div()
                .debug_selector(|| "plan-dock-title".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ui(TypeSize::Small)
                .medium()
                .text_color(c.text_muted)
                .child(plan.title.clone()),
        )
        .children(dismiss.map(|dismiss| {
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
            Icon::new(if collapsed { IconName::ChevronUp } else { IconName::ChevronDown })
                .size(IconSize::Nav)
                .color(c.text_faint),
        );
    div()
        .debug_selector(move || if collapsed { "plan-dock-collapsed".into() } else { "plan-dock".into() })
        .w_full()
        .flex()
        .flex_col()
        .px(space::S1)
        .pt(space::S1)
        .pb(space::S4)
        .mb(-space::S3)
        .rounded_t(radius::CARD)
        .bg(c.surface.blend(c.sunken.opacity(0.45)))
        .border_1()
        .border_color(c.border)
        .child(header)
        .when(!collapsed, |dock| {
            dock.child(div().px(space::S2).flex().flex_col().children(rows("plan-dock", plan.docked(), &plan.blocked_word, cx)))
                .children(plan.more.clone().map(|more| {
                    div()
                        .debug_selector(|| "plan-dock-more".into())
                        .h(px(ROW_HEIGHT))
                        .flex()
                        .items_center()
                        .pl(px(16.) + space::S2 + space::S2)
                        .text_ui(TypeSize::Caption)
                        .text_color(c.text_faint)
                        .child(more)
                }))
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
