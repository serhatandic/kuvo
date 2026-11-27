//! Draft screens for the Help menu popover and What's New view (branch drafts only).

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, div, img, prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, ButtonStyle, Icon, IconName, IconSize, StyledType, TextRole,
    TypeSize,
    anchor::{Placement, Popover},
    icon::kuvo_mark,
    theme::{radius, space},
};

/// Which Help draft state the workspace is rendering for screenshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draft {
    /// Option A: compact Kuvo menu with 14 px icons, External icon mark, bottom-aligned to `?`.
    MenuA,
    /// Option B: text-only macOS-style menu, typographic `↗` mark, flush with the rail foot.
    MenuB,
    /// Option C: airy card matching reference proportions, 16 px icons, full-bleed dividers, flush with rail foot.
    MenuC,
    /// What's New Option A: centered modal sheet over the workspace.
    WhatsNewSheet,
    /// What's New Option B: calm reading page in the main content area.
    WhatsNewPage,
}

impl Draft {
    pub fn is_menu(self) -> bool {
        matches!(self, Self::MenuA | Self::MenuB | Self::MenuC)
    }

    pub fn anchors_to_foot(self) -> bool {
        matches!(self, Self::MenuB | Self::MenuC)
    }
}

const VERSION_LABEL: &str = "Kuvo 0.8.0";
const VERSION_NUMBER: &str = "0.8.0";

struct Highlight {
    icon: IconName,
    title: &'static str,
    body: &'static str,
}

const HIGHLIGHTS: &[Highlight] = &[
    Highlight {
        icon: IconName::Computer,
        title: "All your computers in one window",
        body: "Switch between your Mac, Linux and Windows machines from one place, with updates staged quietly while you work.",
    },
    Highlight {
        icon: IconName::Globe,
        title: "Built-in browser everywhere",
        body: "Agents can open pages, click, type and take screenshots across Mac, Linux and Windows, with the live page right in the side panel.",
    },
    Highlight {
        icon: IconName::Sliders,
        title: "Thinking levels and one model picker",
        body: "Pick a model’s thinking level where it supports one, and search every coding agent, provider and account from a single list.",
    },
    Highlight {
        icon: IconName::Bolt,
        title: "Lighter on memory and battery",
        body: "Quiet sessions release their coding agents after 15 minutes without interrupting background work, and idle computers stay quiet.",
    },
];

/// Anchored popover for the rail's Help button (Options A, B, C).
pub fn menu_popover(draft: Draft, cx: &App) -> AnyElement {
    let (id, gap, card): (&'static str, Pixels, AnyElement) = match draft {
        Draft::MenuA => ("help-draft-menu-a", space::S2, menu_a(cx)),
        Draft::MenuB => ("help-draft-menu-b", space::S2, menu_b(cx)),
        Draft::MenuC => ("help-draft-menu-c", px(10.), menu_c(cx)),
        Draft::WhatsNewSheet | Draft::WhatsNewPage => return div().into_any_element(),
    };
    let wrapped = div().id(id).occlude().pl(gap).child(card);
    Popover::new(format!("{id}-motion"), Placement::beside().align_end().flush(), wrapped).into_any_element()
}

/// Option A: standard Kuvo menu tokens (224 px wide, 4 px padding, 12 px radius, 30 px rows,
/// 14 px Lucide outline icons, 12 px External mark on external links, quiet version line at foot).
fn menu_a(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let row = |ix: usize, icon: IconName, label: &'static str, external: bool| -> AnyElement {
        div()
            .id(("help-a-row", ix))
            .w_full()
            .h(px(30.))
            .px(space::S2)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover({
                let hover = c.hover;
                move |s| s.bg(hover)
            })
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(Icon::new(icon).size(IconSize::Nav).color(c.icon))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(external, |d| d.child(Icon::new(IconName::External).size(IconSize::XSmall).color(c.text_faint)))
            .into_any_element()
    };
    let divider = || div().h(px(1.)).mx(space::S2).my(space::S1).bg(c.border_strong);
    div()
        .w(px(224.))
        .p(space::S1)
        .rounded(radius::POPOVER)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow())
        .flex()
        .flex_col()
        .child(row(0, IconName::Sparkle, "What’s New", false))
        .child(row(1, IconName::Clock, "Changelog", true))
        .child(row(2, IconName::Library, "Documentation", true))
        .child(divider())
        .child(row(3, IconName::Return, "Keyboard Shortcuts", false))
        .child(row(4, IconName::Message, "Send Feedback", false))
        .child(divider())
        .child(
            div()
                .px(space::S2)
                .py(space::S1)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(VERSION_LABEL),
        )
        .into_any_element()
}

/// Option B: text-only compact menu (208 px wide, no leading icons, typographic `↗` mark on
/// browser links, anchored flush with the foot of the rail, quiet version line at the bottom).
fn menu_b(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let row = |ix: usize, label: &'static str, external: bool| -> AnyElement {
        div()
            .id(("help-b-row", ix))
            .w_full()
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover({
                let hover = c.hover;
                move |s| s.bg(hover)
            })
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(external, |d| {
                d.child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("↗"))
            })
            .into_any_element()
    };
    let divider = || div().h(px(1.)).mx(space::S2).my(space::S1).bg(c.border_strong);
    div()
        .w(px(208.))
        .p(space::S1)
        .rounded(radius::POPOVER)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow())
        .flex()
        .flex_col()
        .child(row(0, "What’s New", false))
        .child(row(1, "Changelog", true))
        .child(row(2, "Documentation", true))
        .child(divider())
        .child(row(3, "Keyboard Shortcuts", false))
        .child(row(4, "Send Feedback", true))
        .child(divider())
        .child(
            div()
                .px(px(10.))
                .py(space::S1)
                .flex()
                .items_center()
                .justify_between()
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(VERSION_LABEL),
        )
        .into_any_element()
}

/// Option C: airy card closer to the reference proportions (236 px wide, 16 px card radius,
/// 34 px rows, 14 px body text, 16 px outline icons, full-bleed hairline dividers, quiet footer strip).
fn menu_c(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let row = |ix: usize, icon: IconName, label: &'static str, external: bool| -> AnyElement {
        div()
            .id(("help-c-row", ix))
            .w_full()
            .h(px(34.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(space::S3)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover({
                let hover = c.hover;
                move |s| s.bg(hover)
            })
            .text_ui(TypeSize::Body)
            .text_color(c.text)
            .child(Icon::new(icon).size(IconSize::Medium).color(c.text_muted))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(external, |d| d.child(Icon::new(IconName::External).size(IconSize::Nav).color(c.icon)))
            .into_any_element()
    };
    div()
        .w(px(236.))
        .rounded(radius::CARD)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .p(space::S1_5)
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(row(0, IconName::Sparkle, "What’s New", false))
                .child(row(1, IconName::Clock, "Changelog", true))
                .child(row(2, IconName::Library, "Documentation", true)),
        )
        .child(div().h(px(1.)).w_full().bg(c.border_strong))
        .child(
            div()
                .p(space::S1_5)
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(row(3, IconName::Return, "Keyboard Shortcuts", false))
                .child(row(4, IconName::Message, "Send Feedback", false)),
        )
        .child(div().h(px(1.)).w_full().bg(c.border_strong))
        .child(
            div()
                .px(space::S4)
                .py(space::S2)
                .bg(c.sidebar)
                .flex()
                .items_center()
                .justify_between()
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(VERSION_LABEL),
        )
        .into_any_element()
}

/// What's New Option A: centered sheet over the workspace (matching Kuvo's existing dialog cards).
pub fn whats_new_sheet(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let dark = theme.appearance.is_dark();
    let dim = crate::settings::page::dim(cx);

    let items = HIGHLIGHTS.iter().enumerate().map(|(ix, item)| {
        div()
            .id(("whats-new-sheet-row", ix))
            .flex()
            .items_start()
            .gap(space::S3)
            .child(
                div()
                    .size(px(34.))
                    .flex_none()
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .border_1()
                    .border_color(c.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(item.icon).size(IconSize::Medium).color(c.text_muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(item.title))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(item.body)),
            )
            .into_any_element()
    });

    div()
        .id("whats-new-sheet-scrim")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(space::S6)
        .bg(dim)
        .occlude()
        .child(
            div()
                .id("whats-new-sheet")
                .w(px(480.))
                .max_w_full()
                .rounded(radius::CARD)
                .bg(c.elevated)
                .border_1()
                .border_color(c.border)
                .shadow(theme.elevated_shadow())
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(space::S6)
                        .pt(space::S5)
                        .pb(space::S4)
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(
                            div()
                                .size(px(34.))
                                .flex_none()
                                .rounded(radius::NAV)
                                .bg(c.sunken)
                                .border_1()
                                .border_color(c.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(img(kuvo_mark(dark)).size(px(20.)).flex_none()),
                        )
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
                                        .child(version_pill(VERSION_NUMBER, cx)),
                                )
                                .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Highlights in this release")),
                        )
                        .child(Button::icon_only("whats-new-close", IconName::Close, "Close").size(ButtonSize::Small)),
                )
                .child(div().h(px(1.)).w_full().bg(c.border_strong))
                .child(
                    div()
                        .px(space::S6)
                        .py(space::S5)
                        .flex()
                        .flex_col()
                        .gap(space::S4)
                        .children(items),
                )
                .child(div().h(px(1.)).w_full().bg(c.border_strong))
                .child(
                    div()
                        .px(space::S6)
                        .py(space::S4)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            Button::new("whats-new-changelog", "Full Changelog")
                                .style(ButtonStyle::Ghost)
                                .icon_after(IconName::External),
                        )
                        .child(Button::new("whats-new-done", "Continue").primary().pill()),
                ),
        )
        .into_any_element()
}

/// What's New Option B: calm reading page inside the main content area (keeping rail & sidebar).
pub fn whats_new_page(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = &theme.colors;
    let dark = theme.appearance.is_dark();

    let rows = HIGHLIGHTS.iter().enumerate().map(|(ix, item)| {
        div()
            .id(("whats-new-page-row", ix))
            .when(ix > 0, |d| d.border_t_1().border_color(c.border))
            .px(space::S5)
            .py(space::S4)
            .flex()
            .items_start()
            .gap(space::S4)
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .border_1()
                    .border_color(c.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(item.icon).size(IconSize::Medium).color(c.text_muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(item.title))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(item.body)),
            )
            .into_any_element()
    });

    div()
        .id("whats-new-page")
        .size_full()
        .bg(c.sidebar)
        .flex()
        .flex_col()
        .items_center()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .max_w(px(680.))
                .px(space::S8)
                .py(space::S8)
                .flex()
                .flex_col()
                .gap(space::S6)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            Button::new("whats-new-back", "Back to session")
                                .style(ButtonStyle::Ghost)
                                .size(ButtonSize::Small)
                                .icon(IconName::ChevronLeft),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(
                            div()
                                .size(px(40.))
                                .flex_none()
                                .rounded(radius::POPOVER)
                                .bg(c.card)
                                .border_1()
                                .border_color(c.border)
                                .shadow(theme.card_shadow())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(img(kuvo_mark(dark)).size(px(22.)).flex_none()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(space::S0_5)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(space::S2)
                                        .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("What’s New"))
                                        .child(version_pill(VERSION_NUMBER, cx)),
                                )
                                .child(
                                    div()
                                        .text_ui(TypeSize::Body)
                                        .text_color(c.text_muted)
                                        .child("The highlights of Kuvo 0.8.0, in plain words."),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .rounded(radius::CARD)
                        .bg(c.card)
                        .border_1()
                        .border_color(c.border)
                        .shadow(theme.card_shadow())
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(space::S1)
                        .child(
                            div()
                                .text_ui(TypeSize::Small)
                                .text_color(c.text_muted)
                                .child("Want every fix and smaller change?"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::S1)
                                .text_ui(TypeSize::Small)
                                .medium()
                                .text_color(c.accent)
                                .cursor_pointer()
                                .child("Read the full changelog")
                                .child(Icon::new(IconName::External).size(IconSize::XSmall).color(c.accent)),
                        ),
                ),
        )
        .into_any_element()
}

fn version_pill(version: &'static str, cx: &App) -> AnyElement {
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
        .child(SharedString::from(version))
        .into_any_element()
}
