use gpui::{AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, StatefulInteractiveElement as _, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, ColumnAlign, ColumnRowHeight, Icon, IconName, IconSize, Meter, StyledType, TypeSize, column, column_row,
    pressable_column_row, pressable_column_row_of, selectable_column_row, selectable_column_row_of,
    theme::{radius, space},
};

use crate::{Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Tables",
        "A table's rows: the first cell takes the room left, each column after it keeps its width so the figures line up from row to row. Rows that lead a group stand taller. What runs past its room scrolls.",
        vec![
            section("Column rows: an account's limits", limits(cx), cx),
            section("Rows to pick one from: the selected one keeps its fill, under the pointer too", picked(cx), cx),
            section("Tall rows that open, with a share bar, and their sessions under them", usage(cx), cx),
            section("Dense rows for a tree, and large rows with a thumbnail", forms(cx), cx),
            section("A list that scrolls, and a table that scrolls sideways", scrolling(cx), cx),
        ],
        cx,
    )
}

const PERCENT: Pixels = px(44.);
const WHEN: Pixels = px(96.);
const METER: Pixels = px(52.);
const COST: Pixels = px(76.);
const TOKENS: Pixels = px(68.);
const CACHE: Pixels = px(52.);

fn frame_card(cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div().w(px(560.)).p(space::S2).flex().flex_col().rounded(radius::CARD).border_1().border_color(c.border).bg(c.card)
}

fn limits(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let line = |name: &'static str, left: f32, when: &'static str| {
        column_row()
            .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(name))
            .child(column(METER, ColumnAlign::Center).child(Meter::new(left).width(METER).thin()))
            .child(column(PERCENT, ColumnAlign::End).text_color(c.text_muted).child(format!("{}%", (left * 100.).round() as u32)))
            .child(column(WHEN, ColumnAlign::End).text_color(c.text_faint).child(when))
    };
    frame_card(cx)
        .child(line("Five hours", 0.62, "in 2 h 10 m"))
        .child(line("This week", 0.18, "Mon 09:00"))
        .child(line("Opus this week", 0.04, "Mon 09:00"))
}

fn picked(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let line = |id: &'static str, plan: &'static str, computer: &'static str, left: f32, when: &'static str, selected: bool| {
        selectable_column_row(id, selected, cx)
            .child(div().flex_1().min_w_0().flex().items_center().gap(space::S2)
                .child(div().flex_none().text_color(c.text).child(plan))
                .child(div().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(computer)))
            .child(column(METER, ColumnAlign::Center).child(Meter::new(left).width(METER).thin()))
            .child(column(PERCENT, ColumnAlign::End).text_color(c.text_muted).child(format!("{}%", (left * 100.).round() as u32)))
            .child(column(WHEN, ColumnAlign::End).text_color(c.text_faint).child(when))
    };
    frame_card(cx)
        .child(line("t-pick-1", "Max", "mini-local", 0.0, "Sat 05:00", false))
        .child(line("t-pick-2", "Max", "serhat-mbp", 0.12, "Fri 22:00", true))
        .child(line("t-pick-3", "Pro", "hetzner", 0.58, "Mon 09:00", false))
}

fn figures(cost: &'static str, tokens: &'static str, cache: &'static str, strong: bool, cx: &App) -> [gpui::Div; 3] {
    let c = &cx.theme().colors;
    [
        column(COST, ColumnAlign::End).medium().text_color(if strong { c.text } else { c.text_muted }).child(cost),
        column(TOKENS, ColumnAlign::End).text_color(c.text_muted).child(tokens),
        column(CACHE, ColumnAlign::End).text_color(c.text_faint).child(cache),
    ]
}

fn usage(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let heads = div().flex().items_center().gap(space::S2).px(space::S3).h(px(24.)).text_ui(TypeSize::Caption).text_color(c.text_faint)
        .child(div().flex_1())
        .child(column(METER, ColumnAlign::Center))
        .child(column(COST, ColumnAlign::End).child("Cost"))
        .child(column(TOKENS, ColumnAlign::End).child("Tokens"))
        .child(column(CACHE, ColumnAlign::End).child("Cache"));
    let tall = |id: &'static str, icon: IconName, name: &'static str, share: f32, cost, tokens, cache| {
        pressable_column_row_of(id, ColumnRowHeight::Tall, cx)
            .child(div().flex_1().min_w_0().flex().items_center().gap(space::S2)
                .child(Icon::new(icon).size(IconSize::Nav).color(c.icon))
                .child(div().min_w_0().truncate().medium().text_color(c.text).child(name)))
            .child(column(METER, ColumnAlign::Center).child(Meter::new(share).width(METER).thin().color(c.art.chart_bar)))
            .children(figures(cost, tokens, cache, true, cx))
    };
    let session = |id: &'static str, name: &'static str, cost, tokens, cache| {
        pressable_column_row(id, cx)
            .child(div().flex_1().min_w_0().pl(px(26.)).truncate().text_color(c.text_muted).child(name))
            .child(column(METER, ColumnAlign::Center))
            .children(figures(cost, tokens, cache, false, cx))
    };
    frame_card(cx)
        .child(heads)
        .child(tall("t-mira", IconName::Bot, "Mira", 1., "$41.20", "12.4M", "88%"))
        .child(session("t-mira-1", "Fix the sign-up form", "$18.05", "5.1M", "91%"))
        .child(session("t-mira-2", "Weekly report", "$9.40", "2.6M", "84%"))
        .child(tall("t-web", IconName::Folder, "web", 0.42, "$17.31", "4.9M", "79%"))
        .child(tall("t-box", IconName::Computer, "Studio", 0.12, "$4.88", "1.2M", "62%"))
}

fn forms(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let dense = |id: &'static str, name: &'static str, icon: IconName, selected: bool, depth: f32| {
        selectable_column_row_of(id, ColumnRowHeight::Dense, selected, cx)
            .w_full()
            .pl(space::S2 + px(14. * depth))
            .pr(space::S2)
            .child(Icon::new(icon).size(IconSize::XSmall).color(c.text_faint))
            .child(div().min_w_0().truncate().text_color(if selected { c.text } else { c.text_muted }).child(name))
    };
    let large = |id: &'static str, name: &'static str, source: &'static str, when: &'static str| {
        pressable_column_row_of(id, ColumnRowHeight::Large, cx)
            .child(
                div()
                    .w(px(48.))
                    .h(px(34.))
                    .flex_none()
                    .rounded(px(6.))
                    .bg(c.element)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Image).size(IconSize::Nav).color(c.text_faint)),
            )
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
            .child(column(px(124.), ColumnAlign::Start).text_ui(TypeSize::Caption).text_color(c.text_muted).child(source))
            .child(column(px(74.), ColumnAlign::End).text_ui(TypeSize::Caption).text_color(c.text_faint).child(when))
    };
    let card = |child: gpui::Div| {
        div().flex_1().min_w_0().rounded(radius::CARD).border_1().border_color(c.border).bg(c.card).p(space::S2).flex().flex_col().child(child)
    };
    div()
        .flex()
        .gap(space::S6)
        .items_start()
        .child(card(div().flex().flex_col().child(dense("t-tree-selected", "components", IconName::Folder, true, 1.)).child(dense("t-tree-file", "SignupForm.tsx", IconName::File, false, 2.))))
        .child(
            card(
                div()
                    .flex()
                    .flex_col()
                    .child(large("t-large-1", "Hero Dusk Coastline.png", "Mira", "14m ago"))
                    .child(large("t-large-2", "Q4 Board Brief.pdf", "Scribe", "38m ago")),
            ),
        )
}

fn scrolling(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let names = ["Mira", "Ada", "Sol", "Pip", "Juno", "Rhea", "Orin", "Tess", "Vale", "Wren", "Kai", "Lumi"];
    let list = div().id("tables-scrolling-list").max_h(px(200.)).overflow_y_scroll().flex().flex_col()
        .children(names.iter().enumerate().map(|(ix, name)| {
            column_row()
                .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(*name))
                .child(column(COST, ColumnAlign::End).text_color(c.text_muted).child(format!("${}.{:02}", 40 - ix * 3, (ix * 17) % 100)))
                .child(column(WHEN, ColumnAlign::End).text_color(c.text_faint).child(format!("{} m ago", ix * 7 + 2)))
        }));
    let wide = div().id("tables-wide").w_full().overflow_x_scroll().restrict_scroll_to_axis()
        .child(div().w(px(900.)).flex().flex_col()
            .child(column_row().text_ui(TypeSize::Caption).text_color(c.text_faint)
                .child(div().flex_1().child("Screen"))
                .children(["Light", "Dark", "Width", "Height", "Kept in"].map(|h| column(px(120.), ColumnAlign::End).child(h))))
            .child(column_row().text_color(c.text)
                .child(div().flex_1().child("insights"))
                .children(["yes", "yes", "1280", "960", "gpui/shots"].map(|v| column(px(120.), ColumnAlign::End).child(v)))));
    div().flex().gap(space::S6).items_start()
        .child(frame_card(cx).w(px(300.)).child(list))
        .child(frame_card(cx).w(px(420.)).child(wide))
}
