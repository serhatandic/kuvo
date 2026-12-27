//! What floats over the window: the popover and its card, the dropdown trigger in each look and
//! state, the dialog frame and the confirm.

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, ConfirmDialog, Dropdown, Icon, IconName, IconSize, InlineConfirm, Modal, ModalWidth, PopoverCard, Raised as _,
    StyledType, Toast, TypeSize,
    menu::{Swatch, swatch_drawn},
    small::{Avatar, Checkbox},
    theme::space,
};

use crate::{Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Popovers, dropdowns and dialogs",
        "One raised surface for whatever opens beside its trigger, one trigger for a choice of one, and one frame for whatever holds the window until it’s answered.",
        vec![
            section("Popover: a card, a small form, a menu’s room", popovers(cx), cx),
            section("Dropdown: a field, with something before it or beside it, nothing chosen yet, and off", fields(cx), cx),
            section("Dropdown: a chip and quiet words, as they are, open, the default, a warning, and off", small(cx), cx),
            section("Dialog: a title, the words under it, what it holds, and its buttons", dialogs(cx), cx),
            section("Dialog: a mark and × by its title, and its head (a tile, its name and what it is), plain and with bars", heads(cx), cx),
            section("Confirm: destructive, calm, and with a choice of its own", confirms(cx), cx),
            section("Confirm in place: a panel’s foot, destructive and calm", inline_confirms(cx), cx),
            section("Toast: what was just done, and the way back", toast(cx), cx),
        ],
        cx,
    )
}

fn label(words: &'static str, cx: &App) -> impl IntoElement {
    div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(words)
}

fn labelled(words: &'static str, piece: impl IntoElement, cx: &App) -> AnyElement {
    div().flex().flex_col().gap(space::S2).child(label(words, cx)).child(piece).into_any_element()
}

fn popovers(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let person = PopoverCard::new().child(
        div()
            .flex()
            .flex_col()
            .gap(space::S3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(Avatar::new("Mira").size(px(36.)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Mira"))
                            .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Research bot · on this Mac")),
                    ),
            )
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Reads the morning’s issues and drafts a summary for the team at 8:00.")),
    );
    let form = div()
        .w(px(300.))
        .flex()
        .flex_col()
        .gap(space::S2)
        .popover_content(cx)
        .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Rename Session"))
        .child(
            div()
                .h(px(32.))
                .px(space::S3)
                .flex()
                .items_center()
                .rounded(kuvo_ui::theme::radius::NAV)
                .border_1()
                .border_color(c.border_strong)
                .bg(c.card)
                .text_ui(TypeSize::Body)
                .text_color(c.text)
                .child("Fix the sign-up form"),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(space::S2)
                .child(Button::new("ov-rename-cancel", "Cancel").size(ButtonSize::Small))
                .child(Button::new("ov-rename-save", "Rename").primary().size(ButtonSize::Small)),
        );
    let row = |icon: IconName, words: &'static str, on: bool| {
        div()
            .h(px(30.))
            .px(kuvo_ui::popover::ROW_SIDE)
            .flex()
            .items_center()
            .gap(space::S2)
            .rounded(kuvo_ui::theme::radius::NAV)
            .when(on, |d| d.bg(c.hover))
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(Icon::new(icon).size(IconSize::Nav).color(c.text_muted))
            .child(words)
    };
    let menu = div()
        .w(px(220.))
        .flex()
        .flex_col()
        .popover_surface(cx)
        .child(row(IconName::Compose, "Rename", true))
        .child(row(IconName::Pin, "Pin to Top", false))
        .child(row(IconName::Trash, "Delete Session", false));
    div()
        .flex()
        .items_start()
        .gap(space::S6)
        .child(labelled("A card (280 wide)", person, cx))
        .child(labelled("A small form", form, cx))
        .child(labelled("A menu’s room", menu, cx))
}

fn fields(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let swatch = Swatch { fill: c.surface, edge: c.border_strong, dot: c.accent };
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(space::S6)
        .child(labelled("As it is", Dropdown::new("ov-field", "Every 30 minutes").min_width(px(200.)), cx))
        .child(labelled("Something before it", Dropdown::new("ov-field-swatch", "Kuvo").min_width(px(200.)).leading(swatch_drawn(swatch)), cx))
        .child(labelled(
            "Something beside it",
            div().w(px(260.)).child(
                Dropdown::new("ov-field-detail", "Studio")
                    .full_width()
                    .leading(Icon::new(IconName::Computer).size(IconSize::Nav).color(cx.theme().colors.icon))
                    .detail("3 computers"),
            ),
            cx,
        ))
        .child(labelled("Nothing chosen yet", Dropdown::new("ov-field-none", "").min_width(px(160.)), cx))
        .child(labelled("Off", Dropdown::new("ov-field-off", "On this Mac").min_width(px(160.)).disabled(true), cx))
}

fn small(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let mark = || Icon::new(IconName::Sparkle).size(IconSize::XSmall).color(c.icon);
    let sentence = |piece: Dropdown| div().flex().items_center().gap(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).child("Add a folder on").child(piece);
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(space::S6)
                .child(labelled("Chip", Dropdown::new("ov-chip", "Claude Opus 5.5").chip().leading(mark()), cx))
                .child(labelled("Chip, open", Dropdown::new("ov-chip-open", "Claude Opus 5.5").chip().leading(mark()).open(true), cx))
                .child(labelled("Chip, the default", Dropdown::new("ov-chip-default", "Default tone").chip().muted(true), cx))
                .child(labelled("Chip, off", Dropdown::new("ov-chip-off", "This Mac").chip().disabled(true), cx)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap(space::S6)
                .child(labelled("Quiet, in a sentence", sentence(Dropdown::new("ov-quiet", "This Mac").quiet()), cx))
                .child(labelled("Quiet, open", sentence(Dropdown::new("ov-quiet-open", "This Mac").quiet().open(true)), cx))
                .child(labelled(
                    "Quiet, a warning",
                    div().text_ui(TypeSize::Caption).child(Dropdown::new("ov-quiet-near", "At 80%").quiet().tint(c.warning_text, c.warning)),
                    cx,
                ))
                .child(labelled("Quiet, small and muted", Dropdown::new("ov-quiet-muted", "3").quiet().muted(true).text_size(TypeSize::Caption), cx))
                .child(labelled("Quiet, off", sentence(Dropdown::new("ov-quiet-off", "This Mac").quiet().disabled(true)), cx)),
        )
}

fn dialogs(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let field = |words: &'static str| {
        div()
            .h(px(32.))
            .px(space::S3)
            .flex()
            .items_center()
            .rounded(kuvo_ui::theme::radius::NAV)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.card)
            .text_ui(TypeSize::Body)
            .text_color(c.text)
            .child(words)
    };
    let folder = |name: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S4)
            .py(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
            .child(div().flex_1().child(name))
            .child(Icon::new(IconName::ChevronRight).size(IconSize::Nav).color(c.text_faint))
    };
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(space::S6)
        .child(labelled(
            "Small: a name",
            Modal::new("ov-rename", "Rename Studio")
                .child(field("Studio"))
                .button(Button::new("ov-rename-cancel-2", "Cancel"))
                .button(Button::new("ov-rename-save-2", "Save").primary()),
            cx,
        ))
        .child(labelled(
            "Couldn’t be read: as tall as what it will hold",
            Modal::new("ov-unread", "Rename Studio")
                .child(field("Studio"))
                .unread(kuvo_ui::CouldntLoad::new("ov-unread-failed", "Couldn’t Read Its Name").quiet())
                .button(Button::new("ov-unread-close", "Close"))
                .button(Button::new("ov-unread-again", "Try Again").primary()),
            cx,
        ))
        .child(labelled(
            "Large: a list, with something at the foot’s start",
            Modal::new("ov-folder", "Choose a Folder")
                .width(ModalWidth::Large)
                .description("Kuvo works in the folder you choose.")
                .child(
                    div()
                        .rounded(kuvo_ui::theme::radius::NAV)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.card)
                        .child(folder("kuvo-ai"))
                        .child(div().h(px(1.)).bg(c.border))
                        .child(folder("kuvo-web")),
                )
                .footer_start(Button::new("ov-folder-new", "New Folder…").ghost())
                .button(Button::new("ov-folder-cancel", "Cancel"))
                .button(Button::new("ov-folder-choose", "Choose").primary()),
            cx,
        ))
}

fn confirms(cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(space::S6)
        .child(labelled(
            "Destructive",
            ConfirmDialog::new("ov-confirm", "Delete Mira?", "Delete").message("Its memory, sessions and wake-ups go with it. This can’t be undone.").button_ids("ov-c1", "ov-g1"),
            cx,
        ))
        .child(labelled(
            "What goes ahead is a cancellation",
            ConfirmDialog::new("ov-confirm-keep", "Cancel builder-2?", "Cancel Sandbox")
                .message("It keeps working until 28 December 2026, then it and everything on it are deleted.")
                .keep("Keep Sandbox")
                .button_ids("ov-c4", "ov-g4"),
            cx,
        ))
        .child(labelled(
            "Calm: nothing is destroyed",
            ConfirmDialog::new("ov-confirm-calm", "Move “Mira” to Studio?", "Move")
                .message("Its memory, files, wake-ups and conversation move with it.")
                .calm(true)
                .width(ModalWidth::Medium)
                .button_ids("ov-c2", "ov-g2"),
            cx,
        ))
        .child(labelled(
            "With a choice of its own",
            ConfirmDialog::new("ov-confirm-choice", "Remove kuvo-web?", "Remove")
                .message("It leaves the sidebar. Its sessions stay on this Mac.")
                .choice(Checkbox::new("ov-delete-folder", false).label("Also move its folder to the Trash"))
                .button_ids("ov-c3", "ov-g3"),
            cx,
        ))
}

/// A tile for a head: what the sheet is about (an app's, an outcome's).
fn tile(size: f32, icon: IconName, tone: gpui::Hsla) -> impl IntoElement {
    div().size(px(size)).flex().flex_none().items_center().justify_center().rounded(kuvo_ui::theme::radius::NAV).bg(tone.opacity(0.12)).child(Icon::new(icon).size(IconSize::Medium).color(tone))
}

fn heads(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let line = |words: &'static str| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words);
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(space::S6)
        .child(labelled(
            "A mark and ×: a sign-in",
            Modal::new("ov-signin", "Sign In to GitHub")
                .width(ModalWidth::Medium)
                .title_mark(Icon::new(IconName::Globe).size(IconSize::Nav).color(c.icon))
                .close("ov-signin-x", |_, _, _| {})
                .child(Button::new("ov-signin-browser", "Continue in the Browser").primary().full_width())
                .child(Button::new("ov-signin-token", "Paste a Token").full_width()),
            cx,
        ))
        .child(labelled(
            "Head, plain: how it ended",
            Modal::new("ov-done", "Kuvo Was Removed from Studio")
                .width(ModalWidth::Wide)
                .head(tile(36., IconName::Check, c.success))
                .description("Its sessions and bots are gone from this computer; your other computers keep theirs.")
                .button(Button::new("ov-done-go", "Done").primary()),
            cx,
        ))
        .child(labelled(
            "Head with bars: a sheet about one app",
            Modal::new("ov-app", "Linear")
                .bars()
                .w(px(520.))
                .head(tile(44., IconName::Link, c.accent))
                .description("Issues, projects and cycles, for your agents to read and update.")
                .title_detail("mcp.linear.app")
                .child(line("Signed in on Studio and the Mini."))
                .footer_start(Button::new("ov-app-remove", "Remove").ghost())
                .button(Button::new("ov-app-cancel", "Cancel"))
                .button(Button::new("ov-app-add", "Add").primary()),
            cx,
        ))
}

fn inline_confirms(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let panel = |confirm: InlineConfirm| div().w(px(320.)).rounded(kuvo_ui::theme::radius::NAV).border_1().border_color(c.border).bg(c.surface).overflow_hidden().child(div().h(px(48.))).child(confirm);
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(space::S6)
        .child(labelled(
            "Destructive",
            panel(InlineConfirm::new("ov-inline", "Discard the changes to main.rs?", "Discard").message("What isn’t staged is thrown away.").button_ids("ov-ic1", "ov-ig1")),
            cx,
        ))
        .child(labelled(
            "Calm: it can be undone",
            panel(InlineConfirm::new("ov-inline-calm", "Move notes.md to the Trash?", "Move to Trash").message("It’s a new file, so git keeps nothing of it.").calm(true).button_ids("ov-ic2", "ov-ig2")),
            cx,
        ))
}

fn toast(cx: &App) -> impl IntoElement {
    div().relative().h(px(96.)).rounded(kuvo_ui::theme::radius::CARD).bg(cx.theme().colors.surface).child(Toast::new("g-toast", "Removed “How the blog moves”").action(Button::new("g-toast-undo", "Undo")))
}
