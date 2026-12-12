//! A picker's rows: a long detail gives way before the label and stays inside the row.

use gpui::{
    Bounds, Context, IntoElement, ParentElement, Pixels, Render, Styled, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use kuvo_ui::{Appearance, PickerItem, PickerList, Theme};

const LONG_DETAIL: &str = "design.team.lead@example-company.com · Team · Anthropic · billed monthly";

struct Host;

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            PickerList::new("picker").w(px(320.)).items([
                PickerItem::new("row-long", "Sonnet 4.5")
                    .label_selector("row-long-label")
                    .detail(LONG_DETAIL)
                    .detail_selector("row-long-detail")
                    .checked(true),
                PickerItem::new("row-short", "Sonnet 4.5").label_selector("row-short-label").detail("Pro"),
            ]),
        )
    }
}

fn host(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let (_, cx) = cx.add_window_view(|_, _| Host);
    cx.simulate_resize(size(px(800.), px(600.)));
    cx.run_until_parked();
    cx
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
}

#[gpui::test]
fn a_long_detail_leaves_the_label_room_and_stays_in_its_row(cx: &mut TestAppContext) {
    let cx = host(cx);
    let row = bounds(cx, "row-long");
    let label = bounds(cx, "row-long-label");
    let detail = bounds(cx, "row-long-detail");
    assert!(detail.right() <= row.right() + px(0.5), "the detail runs past its row: {detail:?} / {row:?}");
    assert!(detail.size.width <= row.size.width * 0.5 + px(0.5), "the detail takes at most half the row: {detail:?} / {row:?}");
    assert!(label.size.width >= px(60.), "the label keeps room: {label:?}");
}

/// Beside a long detail its label is as whole as beside a short one: the detail is cut first.
#[gpui::test]
fn a_long_detail_is_cut_before_the_label(cx: &mut TestAppContext) {
    let cx = host(cx);
    let (long, short) = (bounds(cx, "row-long-label"), bounds(cx, "row-short-label"));
    assert!((long.size.width - short.size.width).abs() < px(0.5), "the label gave way to its detail: {long:?} / {short:?}");
    assert!(long.right() <= bounds(cx, "row-long-detail").left(), "the label and its detail overlap");
}
