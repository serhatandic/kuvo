//! Settings › Plans after Add. Fixed examples, rendered with the gallery's `shots -- checkout`.
//! Reopening asks for the same URL. Paid is the frame on the way out, with no extra step.

use std::path::Path;

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, HeadlessAppContext, IntoElement, ParentElement, Render, Styled, Window, div,
    img, px, size,
};
use kuvo_ui::{
    ActiveTheme, Appearance, AvatarFrame, Button, Divider, Icon, IconName, IconSize, Modal, ModalWidth, StatusMark, StyledType,
    TextRole, TextRow, TextSize, Theme, TypeSize,
    backdrop::backdrop,
    icon::kuvo_mark,
    small::spinner,
    theme::{MEDIUM, space},
};

#[derive(Clone, Copy)]
enum Layout {
    Handoff,
    Receipt,
}

#[derive(Clone, Copy)]
enum Scene {
    Waiting,
    Reopening,
    Paid,
    Cancelled,
    Declined,
    Expired,
    SignedOut,
}

struct Checkout {
    layout: Layout,
    scene: Scene,
}

pub fn shots(cx: &mut HeadlessAppContext, out: &Path) -> anyhow::Result<()> {
    use Layout::*;
    use Scene::*;
    let original = cx.update(|cx| TextSize::of(cx));
    for (slug, layout, scene) in [
        ("a", Handoff, Waiting),
        ("b", Receipt, Waiting),
        ("a-paid", Handoff, Paid),
        ("a-reopen", Handoff, Reopening),
        ("a-cancelled", Handoff, Cancelled),
        ("a-declined", Handoff, Declined),
        ("a-expired", Handoff, Expired),
        ("a-signed-out", Handoff, SignedOut),
        ("a-narrow", Handoff, Waiting),
        ("b-narrow", Receipt, Waiting),
    ] {
        let narrow = slug.ends_with("-narrow");
        let width = if narrow { 400. } else { 624. };
        cx.update(|cx| TextSize::set(if narrow { TextSize::Larger } else { original }, cx));
        for look in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(look, cx));
            let window = cx.open_window(size(px(width), px(456.)), |_, cx| cx.new(|_| Checkout { layout, scene }))?;
            let any = window.into();
            cx.run_until_parked();
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            let name = format!("checkout-{slug}-{}.png", look.slug());
            cx.capture_screenshot(any)?.save(out.join(&name))?;
            println!("{name}");
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| TextSize::set(original, cx));
    Ok(())
}

impl Render for Checkout {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = &cx.theme().colors;
        let sheet = match self.layout {
            Layout::Handoff => handoff(self.scene, cx),
            Layout::Receipt => receipt(cx),
        };
        div().relative().size_full().bg(c.sidebar).child(backdrop()).child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c.scrim)
                .p(space::S6)
                .child(sheet),
        )
    }
}

fn status(scene: Scene, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    match scene {
        Scene::Waiting | Scene::Reopening => spinner("checkout-wait", IconSize::Medium, c.accent_text).into_any_element(),
        Scene::Paid => StatusMark::done().into_any_element(),
        Scene::Declined | Scene::SignedOut => StatusMark::failed().into_any_element(),
        Scene::Expired => Icon::new(IconName::Clock)
            .size(IconSize::Medium)
            .color(c.icon)
            .into_any_element(),
        Scene::Cancelled => Icon::new(IconName::Close)
            .size(IconSize::Medium)
            .color(c.icon)
            .into_any_element(),
    }
}

fn transfer(scene: Scene, cx: &App) -> Div {
    let theme = cx.theme();
    let edge = IconSize::XLarge.pixels();
    let line = || Divider::horizontal().strong().w(space::S6);
    div()
        .flex()
        .justify_center()
        .items_center()
        .gap(space::S2)
        .child(
            AvatarFrame::new(space::S10)
                .edge()
                .child(Icon::new(IconName::Globe).size(IconSize::XLarge).color(theme.colors.text)),
        )
        .child(line())
        .child(status(scene, cx))
        .child(line())
        .child(
            AvatarFrame::new(space::S10)
                .edge()
                .child(img(kuvo_mark(theme.appearance)).size(edge)),
        )
}

fn order(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(space::S1)
        .child(
            TextRow::wrapping("order", "Small sandbox")
                .text_size(TypeSize::Body)
                .font_weight(MEDIUM)
                .trailing(div().tabular().child("$19 a month")),
        )
        .child(
            div()
                .text_ui(TypeSize::Small)
                .text_color(cx.theme().colors.text_muted)
                .child("2 CPUs · 4 GB memory · 50 GB disk · Work licence included"),
        )
}

fn privacy(cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(Icon::new(IconName::Lock).size(IconSize::XSmall).color(c.icon))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child("Creem handles payment. Kuvo never sees your card."),
        )
}

fn handoff(scene: Scene, cx: &App) -> Modal {
    use Scene::*;
    let (title, detail) = match scene {
        Waiting => (
            "Finish checkout in your browser",
            "After you pay, Kuvo will add your sandbox automatically.",
        ),
        Reopening => (
            "Reopening checkout…",
            "After you pay, Kuvo will add your sandbox automatically.",
        ),
        Paid => ("Payment received", "Returning to your computers…"),
        Cancelled => ("Checkout cancelled", "You weren’t charged."),
        Declined => ("Card declined", "You weren’t charged. Try a different card."),
        Expired => ("Checkout expired", "You weren’t charged. Start a new checkout to pay."),
        SignedOut => ("Kuvo can’t confirm payment", "You’re signed out. Sign in to check your plan."),
    };
    let modal = Modal::new("handoff", title)
        .title_inside()
        .width(ModalWidth::Medium)
        .child(transfer(scene, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .text_center()
                .pb(space::S2)
                .child(div().text_role(TextRole::PaneTitle).child(title))
                .child(
                    div()
                        .text_ui(TypeSize::Small)
                        .text_color(cx.theme().colors.text_muted)
                        .child(detail),
                ),
        )
        .child(Divider::horizontal())
        .child(order(cx))
        .child(Divider::horizontal());
    let close = || Button::new("close", "Close").ghost();
    match scene {
        Waiting | Reopening => modal
            .child(privacy(cx))
            .button(Button::new("cancel", "Cancel").ghost())
            .button(Button::new("reopen", "Reopen checkout").away().outlined()),
        Paid => modal.child(privacy(cx)),
        SignedOut => modal.button(close()),
        Cancelled | Declined | Expired => modal.button(close()).button(
            Button::new(
                "retry",
                if matches!(scene, Declined) {
                    "Try again"
                } else {
                    "Start again"
                },
            )
            .primary(),
        ),
    }
}

fn receipt(cx: &App) -> Modal {
    let c = &cx.theme().colors;
    Modal::new("receipt", "Finish checkout in your browser")
        .title_inside()
        .width(ModalWidth::Medium)
        .child(order(cx))
        .child(Divider::horizontal().my(space::S1))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(
                    TextRow::wrapping("instruction", "Finish checkout in your browser")
                        .text_size(TypeSize::Body)
                        .font_weight(MEDIUM)
                        .leading(
                            div()
                                .flex()
                                .h(TypeSize::Body.line_height())
                                .items_center()
                                .child(status(Scene::Waiting, cx)),
                        ),
                )
                .child(
                    div()
                        .text_ui(TypeSize::Small)
                        .text_color(c.text_muted)
                        .child("Kuvo adds your sandbox when Creem confirms payment."),
                ),
        )
        .footer_start(Button::new("cancel", "Cancel").ghost())
        .button(Button::new("reopen", "Reopen checkout").primary().away())
}
