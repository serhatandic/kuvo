//! Drafts of the rail's usage card for an agent with several plans, drawn so its height never
//! changes while it's open:
//!
//! - `usage-card-a-select`: one line per plan, none opening; under them, the selected plan's
//!   details in an area as tall as the tallest plan's, whichever is selected.
//! - `usage-card-b-scroll`: rows that open in place, in an area of a fixed height that scrolls.
//! - `usage-card-pin-1-heading`, `usage-card-pin-2-row`: A, with a plan pinned to the ring from
//!   the details' heading, or from a pin at each line's end.
//!
//! Each in its states: one plan; two plans, the first selected, then the second; a plan whose week
//! is used up; a plan not read yet; four plans. Pictures to pick from: nothing here is used by the
//! app. The words are the box's (its card lines, notes and insights).

use gpui::{AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, Pixels, Render, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme as _, ColumnAlign, Icon, IconName, IconSize, Raised as _, StyledType as _, TypeSize,
    theme::{radius, space},
};

/// Which draft.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Draft {
    /// A list of plans; the selected one's details under it.
    Select,
    /// Rows that open in place, in an area that scrolls.
    Scroll,
    /// A, with a plan pinned to the ring from the details' heading.
    PinHeading,
    /// A, with a plan pinned to the ring from a pin at its line's end.
    PinRow,
}

pub struct UsageCards {
    pub draft: Draft,
}

// The card's measures, as the rail's card has them.
const CARD_WIDTH: Pixels = px(340.);
const INSET: Pixels = px(6.);
const PAD: Pixels = space::S3;
const ROW: Pixels = kuvo_ui::row::COLUMN_ROW;
const BAR_WIDTH: Pixels = px(56.);
const PERCENT_WIDTH: Pixels = px(40.);
const WHEN_WIDTH: Pixels = px(72.);
const INDENT: Pixels = px(20.);
/// The detail area's heading: the plan it's about.
const HEADING: Pixels = px(28.);
/// The detail area's foot: what needs you on that plan.
const FOOT: Pixels = px(32.);

/// How the box tones a window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Calm,
    Warning,
    Danger,
    /// Can't be used for now (its week is used up): quiet, never green.
    Held,
}

#[derive(Clone)]
struct Window_ {
    name: &'static str,
    left: f32,
    tone: Tone,
    when: &'static str,
}

#[derive(Clone)]
struct Plan {
    plan: &'static str,
    who: &'static str,
    windows: Vec<Window_>,
    /// The window its line shows (the one that stops it first), as the box says.
    shows: usize,
    /// What needs you, in the box's words, each with its tone.
    foot: Vec<(&'static str, Option<Tone>)>,
    /// Why there are no numbers, in the box's words.
    note: Option<&'static str>,
}

fn used_up_local() -> Plan {
    Plan {
        plan: "Max",
        who: "mini-local",
        windows: vec![Window_ { name: "5-hour", left: 0.64, tone: Tone::Held, when: "2h 10m" }, Window_ { name: "Weekly", left: 0., tone: Tone::Danger, when: "Sat 05:00" }],
        shows: 1,
        foot: vec![("Weekly used up · ", None), ("back at Sat 05:00", Some(Tone::Danger))],
        note: None,
    }
}

fn serhat() -> Plan {
    Plan {
        plan: "Max",
        who: "serhat-mbp",
        windows: vec![Window_ { name: "5-hour", left: 0.88, tone: Tone::Calm, when: "3h 36m" }, Window_ { name: "Weekly", left: 0.12, tone: Tone::Warning, when: "Fri 22:00" }],
        shows: 1,
        foot: vec![("Weekly runs out ", None), ("~Thu 18:20", Some(Tone::Warning))],
        note: None,
    }
}

fn team() -> Plan {
    Plan {
        plan: "Pro",
        who: "hetzner",
        windows: vec![Window_ { name: "5-hour", left: 0.72, tone: Tone::Calm, when: "1h 05m" }, Window_ { name: "Weekly", left: 0.58, tone: Tone::Calm, when: "Mon 09:00" }],
        shows: 1,
        foot: Vec::new(),
        note: None,
    }
}

fn not_read() -> Plan {
    Plan { plan: "Max", who: "devbox", windows: Vec::new(), shows: 0, foot: Vec::new(), note: Some("Fills in once a session runs on this account") }
}

/// A state of the card: its plans, which is selected (or opened), and any opened besides.
struct State {
    label: &'static str,
    plans: Vec<Plan>,
    selected: usize,
    /// B only: opened besides the selected one (it scrolls).
    also: Option<usize>,
    /// B only: scrolled to its end.
    scrolled: bool,
    /// The plan pinned to the ring, where one is.
    pinned: Option<usize>,
    /// The line under the pointer.
    hovered: Option<usize>,
}

fn states(draft: Draft) -> Vec<State> {
    if matches!(draft, Draft::PinHeading | Draft::PinRow) {
        let two = || vec![used_up_local(), serhat()];
        let state = |label, selected, pinned, hovered| State { label, plans: two(), selected, also: None, scrolled: false, pinned, hovered };
        return vec![
            state("Nothing pinned · the ring shows the box's pick", 1, None, None),
            if draft == Draft::PinHeading { state("Another plan selected · it can be pinned", 0, None, None) } else { state("The pointer on a line · its pin shows", 1, None, Some(0)) },
            state("mini-local pinned · selected", 0, Some(0), None),
            state("mini-local pinned · another selected", 1, Some(0), None),
        ];
    }
    let mut states = vec![
        State { label: "One plan", plans: vec![serhat()], selected: 0, also: None, scrolled: false, pinned: None, hovered: None },
        State { label: "Two plans · the first selected", plans: vec![serhat(), team()], selected: 0, also: None, scrolled: false, pinned: None, hovered: None },
        State { label: "Two plans · the second selected", plans: vec![serhat(), team()], selected: 1, also: None, scrolled: false, pinned: None, hovered: None },
        State { label: "A plan whose week is used up", plans: vec![used_up_local(), serhat()], selected: 0, also: None, scrolled: false, pinned: None, hovered: None },
        State { label: "A plan not read yet", plans: vec![serhat(), not_read()], selected: 1, also: None, scrolled: false, pinned: None, hovered: None },
        State { label: "Four plans · the ring's selected", plans: vec![used_up_local(), serhat(), team(), not_read()], selected: 1, also: None, scrolled: false, pinned: None, hovered: None },
    ];
    if draft == Draft::Scroll {
        states.push(State { label: "Two opened · the second scrolled into view", plans: vec![used_up_local(), serhat()], selected: 0, also: Some(1), scrolled: true, pinned: None, hovered: None });
    }
    states
}

impl Render for UsageCards {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (title, says) = match self.draft {
            Draft::Select => ("A · Pick a plan, its details below", "One line per plan; they never open. Clicking one selects it and swaps the details under the list. The details area is as tall as the tallest plan's, so the card keeps one height while it's open."),
            Draft::Scroll => ("B · Rows open in place, in an area that scrolls", "Rows open as today, inside an area of one fixed height: room for the list and one plan's details. A second plan opened scrolls; with none opened, the room stays empty."),
            Draft::PinHeading => ("Pin 1 · From the details' heading", "The selected plan's heading offers Pin to Ring; once pinned it says Pinned, and pressing it again lets the ring pick. The pinned plan's line carries a small pin wherever it is. Selecting a line never pins it."),
            Draft::PinRow => ("Pin 2 · A pin at each line's end", "Each line keeps room for a pin at its end: it shows under the pointer, and stays on the pinned line. Pressing the pin pins or unpins; pressing anywhere else on the line selects it."),
        };
        let cells: Vec<AnyElement> = states(self.draft).into_iter().map(|state| cell(self.draft, state, cx)).collect();
        div()
            .size_full()
            .bg(c.background)
            .font_family(kuvo_ui::theme::UI_FONT)
            .p(space::S8)
            .flex()
            .flex_col()
            .gap(space::S6)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                    .child(div().max_w(px(860.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(says)),
            )
            .child(div().flex().flex_wrap().items_start().gap_x(space::S8).gap_y(space::S8).children(cells))
    }
}

/// A state: its name, then the ring with its card beside it, its head level with the ring's.
fn cell(draft: Draft, state: State, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let card = match draft {
        Draft::Select => select_card(&state, None, cx),
        Draft::Scroll => scroll_card(&state, cx),
        Draft::PinHeading | Draft::PinRow => select_card(&state, Some(draft), cx),
    };
    // (The ring shows the pinned plan, else the box's pick: the one with room.)
    let ringed = state.pinned.map(|ix| state.plans[ix].clone()).unwrap_or_else(|| state.plans.iter().find(|plan| plan.windows.iter().all(|w| w.tone != Tone::Danger)).cloned().unwrap_or_else(|| state.plans[0].clone()));
    div()
        .w(px(420.))
        .flex()
        .flex_col()
        .gap(space::S3)
        .child(div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(state.label))
        .child(div().flex().items_start().gap(space::S2).child(ring(&ringed, state.plans.len(), cx)).child(card))
        .into_any_element()
}

/// The rail's ring the card opens from, with its count where there are several.
fn ring(plan: &Plan, count: usize, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let arc = |ix: usize| plan.windows.get(ix).map(|w| (if w.tone == Tone::Danger { 0. } else { w.left }, tone_fill(w.tone, cx))).unwrap_or((0., c.text_faint));
    let ((outer, outer_color), (inner, inner_color)) = (arc(0), arc(1));
    let size = px(34.);
    div()
        .relative()
        .flex_none()
        .size(size + px(6.))
        .rounded(radius::PILL)
        .bg(c.hover)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .size(size)
                .flex()
                .items_center()
                .justify_center()
                .child(div().absolute().top_0().left_0().child(kuvo_ui::small::ring(size, px(2.5), outer, outer_color, c.border)))
                .child(div().absolute().top(px(4.)).left(px(4.)).child(kuvo_ui::small::ring(size - px(8.), px(2.5), inner, inner_color, c.border)))
                .children(kuvo_ui::icon::Mark::of_service("claude").map(|mark| mark.in_tile(px(14.))))
                .when(count > 1, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(-2.))
                            .right(px(-4.))
                            .h(px(13.))
                            .min_w(px(15.))
                            .px(px(3.))
                            .rounded(radius::PILL)
                            .bg(c.elevated)
                            .border_1()
                            .border_color(c.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(9.))
                            .line_height(px(11.))
                            .text_color(c.text_muted)
                            .child(count.to_string()),
                    )
                }),
        )
        .into_any_element()
}

fn frame(content: impl IntoElement, cx: &App) -> AnyElement {
    div().w(CARD_WIDTH).p(INSET).popover_surface(cx).child(content).into_any_element()
}

/// The head, as today: Claude, when it was read, ↻.
fn head(cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    kuvo_ui::column_row()
        .gap(space::S2)
        .children(kuvo_ui::icon::Mark::of_service("claude").map(|mark| mark.in_tile(px(14.))))
        .child(div().flex_1().min_w_0().truncate().medium().text_color(c.text).child("Claude"))
        .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Updated 6m ago"))
        .child(div().flex_none().size(px(20.)).flex().items_center().justify_center().child(Icon::new(IconName::Refresh).size(IconSize::XSmall).color(c.text_faint)))
        .into_any_element()
}

fn tone_fill(tone: Tone, cx: &App) -> gpui::Hsla {
    let c = &cx.theme().colors;
    match tone {
        Tone::Calm => c.success,
        Tone::Warning => c.warning,
        Tone::Danger => c.danger,
        Tone::Held => c.text_faint,
    }
}

fn tone_words(tone: Tone, cx: &App) -> gpui::Hsla {
    let c = &cx.theme().colors;
    match tone {
        Tone::Calm => c.text,
        Tone::Warning => c.warning_text,
        Tone::Danger => c.danger,
        Tone::Held => c.text_faint,
    }
}

/// A window's bar, % and when, as the Ledger's columns.
fn numbers(window: &Window_, cx: &App) -> Vec<AnyElement> {
    let c = cx.theme().colors.clone();
    let bar = kuvo_ui::Meter::new(window.left).width(BAR_WIDTH).thin().used_up(window.tone == Tone::Danger).color(tone_fill(window.tone, cx));
    let percent = kuvo_ui::column(PERCENT_WIDTH, ColumnAlign::End).text_color(tone_words(window.tone, cx)).child(format!("{}%", (window.left * 100.).round() as u32));
    let when = kuvo_ui::column(WHEN_WIDTH, ColumnAlign::End).text_color(if window.tone == Tone::Held { c.text_faint } else { c.text_muted }).child(div().truncate().child(window.when));
    vec![bar.into_any_element(), percent.into_any_element(), when.into_any_element()]
}

fn numbers_width() -> Pixels {
    BAR_WIDTH + PERCENT_WIDTH + WHEN_WIDTH + space::S2 * 2.
}

/// A plan's name and the computer it's on, quietly after it.
fn plan_name(plan: &Plan, chevron: Option<bool>, pin: bool, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(space::S2)
        .children(chevron.map(|open| div().flex_none().w(px(12.)).flex().justify_center().child(kuvo_ui::Disclosure::new(open).color(if open { c.text_muted } else { c.text_faint }))))
        .child(div().flex_none().text_color(c.text).child(plan.plan))
        .when(pin, |d| d.child(Icon::new(IconName::Pin).size(IconSize::XSmall).color(c.text_muted)))
        .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(plan.who))
        .into_any_element()
}

/// What a plan's line shows at its right: the window that stops it first, or the box's note.
fn line_end(plan: &Plan, cx: &App) -> Vec<AnyElement> {
    let c = cx.theme().colors.clone();
    match (plan.windows.get(plan.shows), plan.note) {
        (Some(window), _) => numbers(window, cx),
        (None, Some(note)) => vec![div().w(numbers_width()).flex_none().truncate().text_right().text_color(c.text_faint).child(note).into_any_element()],
        _ => Vec::new(),
    }
}

/// The box's words for what needs you on a plan, each in its tone.
fn foot_words(plan: &Plan, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .flex()
        .items_baseline()
        .whitespace_nowrap()
        .text_ui(TypeSize::Small)
        .children(plan.foot.iter().map(|(words, tone)| div().text_color(match tone { Some(tone) => tone_words(*tone, cx), None => c.text_muted }).child(*words)))
        .into_any_element()
}

/// A window's row: its name, then its numbers.
fn window_row(window: &Window_, indent: bool, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    kuvo_ui::column_row()
        .child(div().flex_1().min_w_0().when(indent, |d| d.pl(INDENT)).truncate().text_color(if window.tone == Tone::Held { c.text_muted } else { c.text }).child(window.name))
        .children(numbers(window, cx))
        .into_any_element()
}

// MARK: A

/// How tall the details are for a plan: its heading, its windows (or its note), its foot.
fn details_height(plans: &[Plan]) -> Pixels {
    let rows = plans.iter().map(|plan| plan.windows.len().max(1)).max().unwrap_or(1) as f32;
    let foot = if plans.iter().any(|plan| !plan.foot.is_empty()) { FOOT } else { px(0.) };
    HEADING + ROW * rows + foot + space::S1
}

fn select_card(state: &State, pin: Option<Draft>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let selected = &state.plans[state.selected];
    let many = state.plans.len() > 1;
    let rows: Vec<AnyElement> = state
        .plans
        .iter()
        .enumerate()
        .map(|(ix, plan)| {
            let on = ix == state.selected;
            let (pinned, hovered) = (state.pinned == Some(ix), state.hovered == Some(ix));
            // (Pin 2: room for the pin at every line's end, so it never moves the columns.)
            let slot = (pin == Some(Draft::PinRow)).then(|| {
                let color = if pinned { c.text } else { c.text_faint };
                div().flex_none().size(px(20.)).rounded(radius::NAV).flex().items_center().justify_center().when(pinned || hovered, |d| d.child(Icon::new(IconName::Pin).size(IconSize::XSmall).color(color)))
            });
            kuvo_ui::column_row()
                .when(hovered && !on, |d| d.bg(c.hover))
                .when(on, |d| d.bg(c.selected))
                .child(plan_name(plan, None, pinned && pin == Some(Draft::PinHeading), cx))
                .children(line_end(plan, cx))
                .children(slot)
                .into_any_element()
        })
        .collect();
    let offer = (pin == Some(Draft::PinHeading)).then(|| {
        let pinned = state.pinned == Some(state.selected);
        let button = if pinned {
            kuvo_ui::Button::new("pin", "Pinned").size(kuvo_ui::ButtonSize::Small).ghost().icon(IconName::Pin).selected(true)
        } else {
            kuvo_ui::Button::new("pin", "Pin to Ring").size(kuvo_ui::ButtonSize::Small).ghost().icon(IconName::Pin)
        };
        button.into_any_element()
    });
    let details = details(selected, many, &state.plans, offer, cx);
    frame(
        div()
            .flex()
            .flex_col()
            .child(head(cx))
            .when(many, |d| d.children(rows).child(div().mt(space::S1).child(kuvo_ui::Divider::horizontal().strong())))
            .child(details),
        cx,
    )
}

/// The selected plan's details, at the height of the tallest plan's.
fn details(plan: &Plan, many: bool, plans: &[Plan], offer: Option<AnyElement>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let body: Vec<AnyElement> = if plan.windows.is_empty() {
        plan.note.map(|note| div().px(PAD).py(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted).child(note).into_any_element()).into_iter().collect()
    } else {
        plan.windows.iter().map(|window| window_row(window, false, cx)).collect()
    };
    let heading = div()
        .h(HEADING)
        .px(PAD)
        .flex()
        .items_end()
        .pb(px(2.))
        .gap(space::S1)
        .text_ui(TypeSize::Caption)
        .text_color(c.text_muted)
        .child(div().medium().child(plan.plan))
        .child(div().text_color(c.text_faint).child(format!("· {}", plan.who)))
        .children(offer.map(|offer| div().flex_1().flex().justify_end().mb(px(-4.)).mr(px(-6.)).child(offer)));
    let foot = (!plan.foot.is_empty()).then(|| div().h(FOOT).px(PAD).flex().items_center().child(foot_words(plan, cx)));
    div()
        .when(many, |d| d.h(details_height(plans)))
        .flex()
        .flex_col()
        .when(many, |d| d.child(heading))
        .children(body)
        .children(foot)
        .into_any_element()
}

// MARK: B

fn scroll_card(state: &State, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    if state.plans.len() == 1 {
        return select_card(state, None, cx);
    }
    // (Room for the list and one plan's details: a second one opened scrolls.)
    let tallest = state.plans.iter().map(|plan| plan.windows.len().max(1)).max().unwrap_or(1) as f32;
    let area = ROW * (state.plans.len() as f32 + tallest) + FOOT;
    let mut rows: Vec<AnyElement> = Vec::new();
    for (ix, plan) in state.plans.iter().enumerate() {
        let open = ix == state.selected || state.also == Some(ix);
        rows.push(kuvo_ui::column_row().child(plan_name(plan, Some(open), false, cx)).when(!open, |d| d.children(line_end(plan, cx))).into_any_element());
        if open {
            if plan.windows.is_empty() {
                rows.extend(plan.note.map(|note| div().py(space::S1_5).pl(PAD + INDENT).pr(PAD).text_ui(TypeSize::Small).text_color(c.text_muted).child(note).into_any_element()));
            } else {
                rows.extend(plan.windows.iter().map(|window| window_row(window, true, cx)));
            }
            if !plan.foot.is_empty() {
                rows.push(div().h(FOOT).pl(PAD + INDENT).flex().items_center().child(foot_words(plan, cx)).into_any_element());
            }
        }
    }
    // (Scrolled: the list moved up under the head, its thumb at the edge.)
    let shift = if state.scrolled { ROW * 2. + FOOT } else { px(0.) };
    let thumb = state.scrolled.then(|| div().absolute().right(px(1.)).top(px(36.)).w(px(4.)).h(area * 0.55).rounded(radius::PILL).bg(c.border_strong));
    frame(
        div()
            .flex()
            .flex_col()
            .child(head(cx))
            .child(div().relative().h(area).overflow_hidden().child(div().absolute().top(-shift).left_0().right_0().flex().flex_col().children(rows)).children(thumb)),
        cx,
    )
}

/// The pictures: each draft in light and dark, `screens-usage-card-<draft>-<appearance>.png`.
pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    for (slug, draft, height) in [("usage-card-a-select", Draft::Select, 900.), ("usage-card-b-scroll", Draft::Scroll, 1220.), ("usage-card-pin-1-heading", Draft::PinHeading, 920.), ("usage-card-pin-2-row", Draft::PinRow, 920.)] {
        if !only.is_empty() && !only.iter().any(|only| only == slug || only == "usage-card") {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let window = cx.open_window(gpui::size(px(1400.), px(height)), |_, cx| cx.new(|_| UsageCards { draft }))?;
            let any: gpui::AnyWindowHandle = window.into();
            cx.run_until_parked();
            cx.update_window(any, |_, window, _| window.refresh())?;
            cx.run_until_parked();
            let image = cx.capture_screenshot(any)?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(any, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
