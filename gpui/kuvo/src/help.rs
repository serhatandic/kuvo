//! Help: what the column's menu offers under Help, and What's New, as this computer's release has them (`kuvo/help`):
//! the links, the version and the highlights are the box's; this only draws them.

use gpui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use kuvo_box::help::{Help, Highlight};
use kuvo_ui::{
    ActiveTheme, Button, ButtonStyle, IconName, StyledType, TextRole, TypeSize,
    icon::kuvo_mark,
    menu::{MenuEntry, MenuItem},
    theme::{radius, space},
};

use crate::workspace::Workspace;

/// The sheet's width.
const SHEET_WIDTH: f32 = 480.;
/// The mark after an item that opens the browser.
const OPENS_BROWSER: &str = "↗";

/// What Help offers, in the column's menu of the other places: text only, a mark on what opens the
/// browser, the version at its foot. Its links wait for the box's answer; until then (or from a box
/// without one) they're left out.
pub fn items(help: Option<&Help>, workspace: WeakEntity<Workspace>) -> Vec<MenuItem> {
    let open = |link: &str| {
        let link = link.to_owned();
        move |_: &mut Window, cx: &mut App| kuvo_ui::links::open(&link, kuvo_ui::links::Place::HelpMenu, cx)
    };
    let mut items = Vec::new();
    if let Some(help) = help {
        let whats_new = workspace.clone();
        items.extend([
            MenuItem::Entry(MenuEntry::new("What’s New").on_select(move |_, cx| {
                whats_new.update(cx, |workspace, cx| workspace.show_whats_new(cx)).ok();
            })),
            MenuItem::Entry(MenuEntry::new("Changelog").shortcut(OPENS_BROWSER).on_select(open(&help.links.changelog))),
            MenuItem::Entry(MenuEntry::new("Documentation").shortcut(OPENS_BROWSER).on_select(open(&help.links.docs))),
            MenuItem::Separator,
        ]);
    }
    let feedback = workspace.clone();
    items.push(MenuItem::Entry(MenuEntry::new("Keyboard Shortcuts").on_select(move |window, cx| {
        workspace.update(cx, |workspace, cx| workspace.show_shortcuts("", window, cx)).ok();
    })));
    if let Some(help) = help {
        items.push(MenuItem::Separator);
        if help.feedback_form {
            items.push(MenuItem::Entry(MenuEntry::new("Send Feedback").on_select(move |window, cx| {
                feedback.update(cx, |workspace, cx| workspace.show_feedback(window, cx)).ok();
            })));
        }
        items.extend([
            MenuItem::Entry(MenuEntry::new("Report an Issue on GitHub").shortcut(OPENS_BROWSER).on_select(open(&help.links.feedback))),
            MenuItem::Separator,
            MenuItem::Header(format!("Kuvo {}", help.version).into()),
        ]);
    }
    items
}

/// What's New: a sheet over the window with the release's highlights, Full Changelog and
/// Continue. Esc, the close button, Continue or a click outside it put it away.
pub fn whats_new(help: &Help, focus: &FocusHandle, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let appearance = theme.appearance;
    let changelog = help.links.changelog.clone();
    let items = grouped(&help.news.highlights, cx);
    let scrim = crate::overlay::backdrop("whats-new-scrim", crate::overlay::closing(cx, |this: &mut Workspace, _, cx| this.close_whats_new(cx)), cx)
        .debug_selector(|| "whats-new".into())
        .flex()
        .items_center()
        .justify_center()
        .p(space::S6)
        .track_focus(focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                this.close_whats_new(cx);
                cx.stop_propagation();
            }
        }))
        .child(
            kuvo_ui::Modal::new("whats-new-sheet", "What’s New")
                .bars()
                .occlude()
                .w(px(SHEET_WIDTH))
                .max_h_full()
                // (A click on the sheet stays on it.)
                .on_click(|_, _, cx| cx.stop_propagation())
                .title_element(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(tile(div().child(img(kuvo_mark(appearance)).size(px(20.)).flex_none()), cx))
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
                                        .child(version_pill(&help.news.version)),
                                )
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Highlights in this release")),
                        ),
                )
                .children(items)
                .footer_start(
                    Button::new("whats-new-changelog", "Full Changelog")
                        .style(ButtonStyle::Ghost)
                        .icon_after(IconName::External)
                        .on_click(move |_, _, cx| kuvo_ui::links::open(&changelog, kuvo_ui::links::Place::WhatsNew, cx)),
                )
                .button(
                    Button::new("whats-new-done", "Continue")
                        .primary()
                        .pill()
                        .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
                ),
        );
    crate::overlay::over_window("whats-new", scrim)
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

/// One highlight: its title and its words, no icon (#5384: a few had one, the rest none).
fn highlight(ix: usize, item: &Highlight, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .id(("whats-new-highlight", ix))
        .debug_selector(move || format!("whats-new-highlight-{ix}"))
        .flex()
        .items_start()
        .gap(space::S3)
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

/// The square the mark sits in.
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

fn version_pill(version: &str) -> AnyElement {
    kuvo_ui::Chip::new("help-version", version.to_owned()).pill().quiet().strong().into_any_element()
}
