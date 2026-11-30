//! Help: the rail's Help menu and What's New, as this computer's release has them (`kuvo/help`):
//! the links, the version and the highlights are the box's; this only draws them.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use kuvo_box::help::{Help, Highlight};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, ButtonStyle, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    anchor::{Placement, Popover},
    icon::kuvo_mark,
    menu::{Menu, MenuEntry, PopoverMenuHandle},
    theme::{radius, space},
};

use crate::workspace::Workspace;

/// The menu's width: its longest item and its mark, with room to breathe.
const MENU_WIDTH: f32 = 208.;
/// The sheet's width.
const SHEET_WIDTH: f32 = 480.;
/// Where Keyboard Shortcuts opens.
const SHORTCUTS: &str = "yours/shortcuts";
/// The mark after an item that opens the browser.
const OPENS_BROWSER: &str = "↗";

/// The Help menu: text only, a mark on what opens the browser, the version at its foot. Its
/// links wait for the box's answer; until then (or from a box without one) they're left out.
pub fn menu(help: Option<&Help>, workspace: WeakEntity<Workspace>, cx: &mut App) -> Entity<Menu> {
    let open = |link: &str| {
        let link = link.to_owned();
        move |_: &mut Window, cx: &mut App| kuvo_ui::links::open(&link, kuvo_ui::links::Place::HelpMenu, cx)
    };
    cx.new(|cx| {
        let mut menu = Menu::new(cx).width(px(MENU_WIDTH));
        if let Some(help) = help {
            let whats_new = workspace.clone();
            menu = menu
                .entry(MenuEntry::new("What’s New").on_select(move |_, cx| {
                    whats_new.update(cx, |workspace, cx| workspace.show_whats_new(cx)).ok();
                }))
                .entry(MenuEntry::new("Changelog").shortcut(OPENS_BROWSER).on_select(open(&help.links.changelog)))
                .entry(MenuEntry::new("Documentation").shortcut(OPENS_BROWSER).on_select(open(&help.links.docs)))
                .separator();
        }
        menu = menu.entry(MenuEntry::new("Keyboard Shortcuts").on_select(move |window, cx| {
            workspace.update(cx, |workspace, cx| workspace.show_setting(SHORTCUTS, window, cx)).ok();
        }));
        if let Some(help) = help {
            menu = menu
                .entry(MenuEntry::new("Send Feedback").shortcut(OPENS_BROWSER).on_select(open(&help.links.feedback)))
                .separator()
                .header(format!("Kuvo {}", help.version));
        }
        menu
    })
}

/// The open menu, beside the rail's foot, its foot level with the rail's: drawn as a child of
/// the foot.
pub fn menu_popover(handle: &PopoverMenuHandle) -> Option<AnyElement> {
    let menu = handle.view()?;
    let card = div().pl(space::S2).child(menu);
    Some(Popover::new("help-menu-motion", Placement::beside().align_end().flush(), card).into_any_element())
}

/// What's New: a sheet over the window with the release's highlights, Full Changelog and
/// Continue. Esc, the close button, Continue or a click outside it put it away.
pub fn whats_new(help: &Help, focus: &FocusHandle, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let dark = theme.appearance.is_dark();
    let changelog = help.links.changelog.clone();
    let items = grouped(&help.news.highlights, cx);
    div()
        .id("whats-new-scrim")
        .debug_selector(|| "whats-new".into())
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(space::S6)
        .bg(crate::bots::dim(cx))
        .occlude()
        .track_focus(focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                this.close_whats_new(cx);
                cx.stop_propagation();
            }
        }))
        .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx)))
        .child(
            div()
                .id("whats-new")
                .w(px(SHEET_WIDTH))
                .max_w_full()
                .max_h_full()
                .rounded(radius::CARD)
                .bg(c.elevated)
                .border_1()
                .border_color(c.border)
                .shadow(theme.elevated_shadow())
                .overflow_hidden()
                .flex()
                .flex_col()
                // (A click on the sheet stays on it.)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .px(space::S6)
                        .pt(space::S5)
                        .pb(space::S4)
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(tile(div().child(img(kuvo_mark(dark)).size(px(20.)).flex_none()), cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(space::S2)
                                        .child(div().text_role(TextRole::PaneTitle).text_color(c.text).child("What’s New"))
                                        .child(version_pill(&help.news.version, cx)),
                                )
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Highlights in this release")),
                        )
                        .child(
                            Button::icon_only("whats-new-close", IconName::Close, "Close")
                                .size(ButtonSize::Small)
                                .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
                        ),
                )
                .child(div().flex_none().h(px(1.)).w_full().bg(c.border_strong))
                .child(
                    div()
                        .id("whats-new-highlights")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(space::S6)
                        .py(space::S5)
                        .flex()
                        .flex_col()
                        .gap(space::S3)
                        .children(items),
                )
                .child(div().flex_none().h(px(1.)).w_full().bg(c.border_strong))
                .child(
                    div()
                        .flex_none()
                        .px(space::S6)
                        .py(space::S4)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            Button::new("whats-new-changelog", "Full Changelog")
                                .style(ButtonStyle::Ghost)
                                .icon_after(IconName::External)
                                .on_click(move |_, _, cx| kuvo_ui::links::open(&changelog, kuvo_ui::links::Place::WhatsNew, cx)),
                        )
                        .child(
                            Button::new("whats-new-done", "Continue")
                                .primary()
                                .pill()
                                .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
                        ),
                ),
        )
        .into_any_element()
}

/// The highlights in the release's order, each group's heading over its first: short titled
/// entries to scan, never a wall of lines.
fn grouped(highlights: &[Highlight], cx: &App) -> Vec<AnyElement> {
    let c = &cx.theme().colors;
    let mut shown = Vec::new();
    let mut last: Option<&str> = None;
    for (ix, item) in highlights.iter().enumerate() {
        let group = item.group.as_deref();
        if let Some(name) = group.filter(|name| last != Some(*name)) {
            let selector = format!("whats-new-group-{name}");
            shown.push(
                div()
                    .debug_selector(move || selector)
                    .when(ix > 0, |d| d.pt(space::S2))
                    .text_ui(TypeSize::Caption)
                    .medium()
                    .text_color(c.text_faint)
                    .child(SharedString::from(name.to_owned()))
                    .into_any_element(),
            );
        }
        last = group;
        shown.push(highlight(ix, item, cx));
    }
    shown
}

/// One highlight: its icon where the release gave one the app has, its title, its words.
fn highlight(ix: usize, item: &Highlight, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let icon = item.icon.as_deref().and_then(|name| IconName::ALL.iter().copied().find(|icon| icon.name() == name));
    div()
        .id(("whats-new-highlight", ix))
        .debug_selector(move || format!("whats-new-highlight-{ix}"))
        .flex()
        .items_start()
        .gap(space::S3)
        .children(icon.map(|icon| tile(div().child(Icon::new(icon).size(IconSize::Medium).color(c.text_muted)), cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .children(item.title.clone().map(|title| div().debug_selector(move || format!("whats-new-title-{ix}")).text_ui(TypeSize::Body).medium().text_color(c.text).child(title)))
                .child(
                    div()
                        .text_ui(if item.title.is_some() { TypeSize::Small } else { TypeSize::Body })
                        .text_color(if item.title.is_some() { c.text_muted } else { c.text })
                        .child(item.body.clone()),
                ),
        )
        .into_any_element()
}

/// The square an icon or the mark sits in.
fn tile(content: gpui::Div, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    content
        .size(px(34.))
        .flex_none()
        .rounded(radius::NAV)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .flex()
        .items_center()
        .justify_center()
}

fn version_pill(version: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .px(space::S2)
        .py(space::S0_5)
        .rounded(radius::PILL)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .text_ui(TypeSize::Caption)
        .medium()
        .text_color(c.text_muted)
        .child(SharedString::from(version.to_owned()))
        .into_any_element()
}
