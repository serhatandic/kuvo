use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, ButtonStyle, IconName, IconSize, ShownState, StyledType, TypeSize,
    theme::{radius, space},
};

use crate::{Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Buttons",
        "Primary for the one thing to do, secondary for real alternatives, ghost for quiet actions. Calls to action are pills.",
        vec![
            section("Every style in every state", states(cx), cx),
            section("Sizes, icons and shortcuts", sizes(cx), cx),
            section("Window controls", window_controls(cx), cx),
            section("Icon-only", icon_only(cx), cx),
            section("On a row: a choice that opens (its mark, words and detail), held, a dot that wants you, words only; a face", row_chips(cx), cx),
            section("Over a picture, on the viewer’s chrome (dark in every theme)", over_picture(cx), cx),
            section("In a dialog", dialog(cx), cx),
        ],
        cx,
    )
}

fn header(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_ui(TypeSize::Caption)
        .text_color(cx.theme().colors.text_faint)
        .child(text)
}

fn states(cx: &App) -> impl IntoElement {
    let columns: [(&str, Option<ShownState>, bool); 5] = [
        ("Rest", None, false),
        ("Hover", Some(ShownState::Hovered), false),
        ("Pressed", Some(ShownState::Pressed), false),
        ("Keyboard focus", Some(ShownState::Focused), false),
        ("Disabled", None, true),
    ];
    let styles: [(&str, ButtonStyle, bool, &str); 6] = [
        ("Primary pill", ButtonStyle::Primary, true, "Connect device"),
        ("Primary", ButtonStyle::Primary, false, "Create bot"),
        ("Secondary", ButtonStyle::Secondary, false, "Connect"),
        ("Ghost", ButtonStyle::Ghost, false, "Skip"),
        ("Accent", ButtonStyle::Accent, false, "Send"),
        ("Destructive", ButtonStyle::Destructive, false, "Discard"),
    ];
    let label_w = px(112.);
    let col_w = px(150.);
    div()
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(
            div()
                .flex()
                .child(div().w(label_w))
                .children(columns.iter().map(|(name, _, _)| div().w(col_w).child(header(name, cx)))),
        )
        .children(styles.iter().enumerate().map(|(row, (name, style, pill, label))| {
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .w(label_w)
                        .text_ui(TypeSize::Small)
                        .text_color(cx.theme().colors.text_muted)
                        .child(*name),
                )
                .children(columns.iter().enumerate().map(|(col, (_, shown, disabled))| {
                    let mut button = Button::new(("state", row * 10 + col), *label)
                        .style(*style)
                        .disabled(*disabled);
                    if *pill {
                        button = button.pill();
                    }
                    if let Some(shown) = shown {
                        button = button.shown(*shown);
                    }
                    div().w(col_w).flex().child(button)
                }))
        }))
}

fn sizes(cx: &App) -> impl IntoElement {
    let _ = cx;
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(Button::new("s-small", "Small").size(ButtonSize::Small))
                .child(Button::new("s-medium", "Medium"))
                .child(Button::new("s-large", "Large").size(ButtonSize::Large))
                .child(Button::new("s-large-pill", "Get started").primary().pill().size(ButtonSize::Large))
                .child(Button::new("s-loading", "Connecting").primary().pill().size(ButtonSize::Large).loading(true))
                .child(Button::new("s-find", "Find Skill"))
                .child(Button::new("s-finding", "Find Skill").in_place().loading(true)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(Button::new("i-new", "New session").icon(IconName::Plus))
                .child(Button::new("i-model", "Claude Opus 5.5").ghost().icon_after(IconName::ChevronDown))
                .child(Button::new("i-back", "Back").ghost().icon(IconName::ChevronLeft).hanging())
                .child(Button::new("i-open", "Open in browser").icon_after(IconName::External))
                .child(Button::new("i-continue", "Continue").primary().shortcut("↩"))
                .child(Button::new("i-continue-2", "Continue").shortcut("⌘↩")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .self_start()
                .gap(space::S1)
                .p(space::S1)
                .rounded(radius::NAV + px(4.))
                .bg(cx.theme().colors.sunken)
                .child(Button::new("seg-1", "Monthly").ghost().selected(true).size(ButtonSize::Small))
                .child(Button::new("seg-2", "Annual").ghost().size(ButtonSize::Small))
                .child(Button::new("seg-3", "Custom").ghost().size(ButtonSize::Small)),
        )
}

fn icon_only(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .items_center()
        .gap(space::S6)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S1)
                .child(Button::icon_only("io-sidebar", IconName::Sidebar, "Show sidebar"))
                .child(Button::icon_only("io-back", IconName::ChevronLeft, "Back"))
                .child(Button::icon_only("io-fwd", IconName::ChevronRight, "Forward").disabled(true))
                .child(Button::icon_only("io-search", IconName::Search, "Search").shown(ShownState::Hovered))
                .child(Button::icon_only("io-more", IconName::More, "More")),
        )
        .child(div().w(px(1.)).h(px(24.)).bg(c.border))
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .children([None, Some(ShownState::Hovered), Some(ShownState::Pressed), Some(ShownState::Focused)].into_iter().enumerate().map(|(at, shown)| {
                    let button = Button::icon_only(("io-soft", at), IconName::Search, "Search").soft().pill().icon_size(IconSize::Medium);
                    match shown { Some(state) => button.shown(state), None => button.dot(c.warning) }
                }))
                .child(Button::icon_only("io-soft-new", IconName::Plus, "New").soft().pill().icon_size(IconSize::Round))
                .child(Button::icon_only("io-soft-open", IconName::Plus, "New").soft().pill().icon_size(IconSize::Round).selected(true))
                .child(Button::icon_only("io-soft-off", IconName::Plus, "New").soft().pill().icon_size(IconSize::Round).disabled(true))
                .child(Button::icon_only("io-plus", IconName::Plus, "Attach").style(ButtonStyle::Secondary).pill())
                .child(Button::icon_only("io-mic", IconName::Mic, "Dictate").style(ButtonStyle::Secondary).pill())
                .child(Button::icon_only("io-send", IconName::ArrowUp, "Send").accent().pill())
                .child(Button::icon_only("io-stop", IconName::Stop, "Stop").primary().pill())
                .child(Button::icon_only("io-send-off", IconName::ArrowUp, "Send").accent().pill().disabled(true)),
        )
}

fn row_chips(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let chip = |id: &'static str, label: &'static str| Button::new(id, label).ghost().size(ButtonSize::Small).label_size(TypeSize::Small).regular();
    let mark = kuvo_ui::icon::provider_mark("anthropic").map(|(_, path)| kuvo_ui::icon::Mark::new(path).icon_size(kuvo_ui::IconSize::Nav).color(kuvo_ui::icon::provider_mark_color("anthropic").unwrap_or(c.icon)));
    div()
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S1)
                .children(mark.map(|mark| chip("rc-model", "Opus 5.5").leading(mark).detail("High").into_any_element()))
                .child(chip("rc-mode", "Ask First").icon(IconName::Hand))
                .child(chip("rc-mode-held", "Full Access").icon(IconName::Bolt).dot(c.warning))
                .child(chip("rc-hover", "Opus 5.5").detail("High").shown(ShownState::Hovered))
                .child(chip("rc-held", "Sonnet 5.5").disabled(true))
                .child(chip("rc-said", "Opus 5.5").quiet().said().tooltip("This subagent’s agent picks its model.")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(div().w(px(150.)).flex().child(chip("rc-narrow", "Claude Opus 5.5 with a long name").detail("High").shrinks()))
                .child(Button::mark_only("rc-update", kuvo_ui::Icon::new(IconName::ArrowDown).size(kuvo_ui::IconSize::Large).color(c.icon), "Update ready").dot(c.accent))
                .child(Button::mark_only("rc-update-open", kuvo_ui::Icon::new(IconName::Warning).size(kuvo_ui::IconSize::Large).color(c.warning), "Couldn’t update").selected(true))
                .child(Button::mark_only("rc-face", kuvo_ui::Avatar::new("Mira").size(px(20.)), "Ask Mira").pill())
                .child(Button::new("rc-pick", "Mira").outlined().pill().leading(kuvo_ui::Avatar::new("Mira").size(px(20.))).selected(true).icon_after(IconName::Check))
                .child(Button::new("rc-past", "Due Dec 2").ghost().label_color(c.danger).icon(IconName::Clock)),
        )
}

fn over_picture(cx: &App) -> impl IntoElement {
    let v = &cx.theme().colors.viewer;
    div()
        .flex()
        .flex_col()
        .gap(space::S3)
        .p(space::S5)
        .rounded(radius::CARD)
        .bg(v.scrim)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(Button::icon_only("op-prev", IconName::ChevronLeft, "Previous image").style(ButtonStyle::Overlay).pill().size(ButtonSize::Large))
                .child(
                    kuvo_ui::ViewerPill::bar("op-name")
                        .child(kuvo_ui::ViewerPill::tag("op-tag", "Shown"))
                        .child(div().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(v.text).child("screenshot.png"))
                        .child(div().flex_none().text_ui(TypeSize::Caption).text_color(v.text_faint).child("1440 × 900")),
                )
                .child(
                    kuvo_ui::ViewerPill::bar("op-actions")
                        .gap(px(2.))
                        .px(space::S1_5)
                        .child(Button::icon_only("op-copy", IconName::Copy, "Copy image").style(ButtonStyle::OverlayGhost).pill())
                        .child(Button::icon_only("op-save", IconName::ArrowDown, "Save copy…").style(ButtonStyle::OverlayGhost).pill().shown(ShownState::Hovered)),
                )
                .child(Button::icon_only("op-close", IconName::Close, "Close (Esc)").style(ButtonStyle::Overlay).pill())
                .child(Button::icon_only("op-next", IconName::ChevronRight, "Next image").style(ButtonStyle::Overlay).pill().size(ButtonSize::Large).disabled(true)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .child(kuvo_ui::ViewerPill::caption("op-caption", "The settings page, after the change"))
                .child(kuvo_ui::ViewerPill::said("op-said", "Couldn’t save the copy.", Some(cx.theme().colors.danger))),
        )
}

fn dialog(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let c = &theme.colors;
    div().flex().justify_center().child(
        div()
            .flex()
            .flex_col()
            .w(px(460.))
            .gap(space::S5)
            .p(space::S6)
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Stop this session?"))
                    .child(
                        div()
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .child("The agent stops after its current step. Its changes stay in the worktree."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .child(Button::new("d-cancel", "Cancel").ghost())
                    .child(Button::new("d-stop", "Stop session").primary().shortcut("↩")),
            ),
    )
}

fn window_controls(cx: &App) -> impl IntoElement {
    use gpui::WindowButton::*;
    use kuvo_ui::caption;
    div().flex().items_center().gap(space::S4)
        .child(caption::menu_button(false, cx))
        .child(caption::windows(px(44.), false, cx))
        .child(caption::windows(px(44.), true, cx))
        .children(caption::linux(&[Close], false, cx))
        .children(caption::linux(&[Close, Minimize, Maximize], false, cx))
}
