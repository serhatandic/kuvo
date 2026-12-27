//! Long, user-supplied button labels must give the other parts their room.
use gpui::{Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div, px, size};
use kuvo_ui::{Appearance, Button, IconName, IconSize, Theme, theme::space};

struct Buttons;

impl Render for Buttons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let long = |id: &'static str| {
            Button::new(id, "Release notes for the desktop and phone 📚 ".repeat(8))
                .label_selector(format!("{id}-label"))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(long("page").full_width())
            .child(long("pinned").full_width().icon(IconName::Pin))
            .child(
                long("project")
                    .full_width()
                    .icon_after(IconName::ChevronDown)
                    .shortcut("⌘O"),
            )
            .child(
                long("branch")
                    .full_width()
                    .icon(IconName::Branch)
                    .detail("Local")
                    .detail_selector("where"),
            )
            .child(div().flex().child(long("model").shrinks().icon(IconName::Globe)))
            .child(
                div()
                    .flex()
                    .child(long("file").icon(IconName::Paperclip))
                    .child(Button::icon_only("remove", IconName::Close, "Remove")),
            )
            .child(
                div()
                    .flex()
                    .child(long("computer").icon(IconName::Computer).tooltip("Runs on")),
            )
            .child(div().flex().child(long("session").label_max_w(px(160.))))
            .child(div().flex().child(long("bot").truncate_at(px(240.))))
            .child(Button::new("short", "Inbox").full_width().label_selector("short-label"))
    }
}

#[gpui::test]
fn labels_stay_in_the_padding_and_leave_the_icons_their_full_width(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let (_, cx) = cx.add_window_view(|_, _| Buttons);
    for width in [172., 600.] {
        cx.simulate_resize(size(px(width), px(360.)));
        cx.run_until_parked();
        let mut at = |id| cx.debug_bounds(id).unwrap();
        let side = space::S3 + px(1.);
        let icon = IconSize::Nav.pixels() + space::S1_5;
        for (id, label, left, right) in [
            ("page", "page-label", side, side),
            ("pinned", "pinned-label", side + icon, side),
            ("project", "project-label", side, side + icon + space::S4),
            ("branch", "branch-label", side + icon, side),
            ("model", "model-label", side + icon, side),
        ] {
            let button = at(id);
            let words = at(label);
            assert_eq!(button.size.width, px(width), "{id}");
            assert!(
                words.left() >= button.left() + left && words.right() <= button.right() - right,
                "{id}: {words:?} in {button:?}"
            );
            assert!(words.size.width > px(0.));
        }
        for (id, label) in [
            ("file", "file-label"),
            ("computer", "computer-label"),
            ("session", "session-label"),
            ("bot", "bot-label"),
        ] {
            let button = at(id);
            let words = at(label);
            assert!(button.right() <= px(width), "{id}: {button:?}");
            assert!(words.left() >= button.left() + side && words.right() <= button.right() - side);
        }
        assert!(at("remove").right() <= px(width));
        assert!(at("branch-label").right() < at("where").left());
        assert!(at("where").right() <= at("branch").right() - side);
    }
}

#[gpui::test]
fn a_title_that_fits_stays_centred_without_a_tooltip(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let (_, cx) = cx.add_window_view(|_, _| Buttons);
    cx.simulate_resize(size(px(320.), px(360.)));
    cx.run_until_parked();
    let button = cx.debug_bounds("short").unwrap();
    let label = cx.debug_bounds("short-label").unwrap();
    assert!((label.center().x - button.center().x).abs() <= px(1.));
    cx.simulate_mouse_move(label.center(), None, gpui::Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tooltip-Inbox").is_none());
}
