//! Drafts of four pieces for the whole app (a button with clear sizes, one list row, one section
//! header every group has, one empty state that can carry an action), drawn on mini-local ›
//! Storage in two layouts: rows in cards under their headings (`pieces-a-cards`), and rows on the
//! page under their headings, a line between them (`pieces-b-lines`); and each piece's states
//! (`pieces-states`). Pictures to pick from: nothing here is used by the app.

use gpui::{
    AnyElement, App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use kuvo_ui::{
    ActiveTheme as _, Icon, IconName, IconSize, StyledType as _, TextRole, TypeSize,
    row::{NavRow, SectionHeader},
    theme::{radius, space},
};

/// How a page's groups are drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Each group's rows in a card under its heading, as now.
    Cards,
    /// Each group's rows on the page under its heading, a thin line between them.
    Lines,
}

/// What's drawn: the page in a layout, or the pieces' states.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Draft {
    Page(Layout),
    States,
}

pub struct Pieces {
    pub draft: Draft,
}

// ---------------------------------------------------------------------------------------------
// 1. The button
// ---------------------------------------------------------------------------------------------

/// How tall: 24 px in dense toolbars, 28 px at a row's end, 32 px on a sheet or a card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Small,
    Row,
    Medium,
}

impl Size {
    fn height(self) -> f32 {
        match self {
            Size::Small => 24.,
            Size::Row => 28.,
            Size::Medium => 32.,
        }
    }
    fn type_size(self) -> TypeSize {
        match self {
            Size::Small => TypeSize::Small,
            Size::Row | Size::Medium => TypeSize::Body,
        }
    }
    fn padding(self) -> gpui::Pixels {
        match self {
            Size::Small => space::S2,
            Size::Row => px(10.),
            Size::Medium => space::S3,
        }
    }
}

/// Where it leads, said by a mark after its words.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leads {
    /// It does its thing here.
    Here,
    /// It opens a page under this one: ›.
    Opens,
    /// It goes somewhere else (another view, another computer, the browser): ↗.
    Away,
}

/// Drawn as if under the pointer, pressed or focused, for the pictures.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Rest,
    Hover,
    Pressed,
    Focus,
}

#[derive(Clone)]
struct Button {
    id: SharedString,
    label: SharedString,
    size: Size,
    leads: Leads,
    /// It takes something away: tinted red here; the strong red is its confirmation's.
    removes: bool,
    disabled: bool,
    icon: Option<IconName>,
    shown: Shown,
}

fn button(id: &str, label: &str) -> Button {
    Button { id: SharedString::from(format!("pieces-button-{id}")), label: SharedString::from(label.to_owned()), size: Size::Row, leads: Leads::Here, removes: false, disabled: false, icon: None, shown: Shown::Rest }
}

impl Button {
    fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }
    fn opens(mut self) -> Self {
        self.leads = Leads::Opens;
        self
    }
    fn away(mut self) -> Self {
        self.leads = Leads::Away;
        self
    }
    fn removes(mut self) -> Self {
        self.removes = true;
        self
    }
    fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }
    fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }
    fn shown(mut self, shown: Shown) -> Self {
        self.shown = shown;
        self
    }

    fn draw(self, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let dark = cx.theme().appearance == kuvo_ui::Appearance::Dark;
        // Outlined, clear at rest; a wash under the pointer, a deeper one pressed. One that takes
        // something away says so in red words and a red-tinted edge and wash.
        let (text, edge, hover, pressed, mark) = if self.removes {
            let edge = c.danger.opacity(if dark { 0.55 } else { 0.42 });
            (c.danger, edge, c.danger.opacity(if dark { 0.14 } else { 0.07 }), c.danger.opacity(if dark { 0.22 } else { 0.13 }), c.danger)
        } else {
            (c.text, c.border_strong, c.hover, c.pressed, c.icon)
        };
        // Off: only its words and edge fade (never the whole button), and it isn't pressed.
        let (text, edge, mark) = if self.disabled { (c.text_faint, c.border, c.text_faint) } else { (text, edge, mark) };
        let fill = match (self.disabled, self.shown) {
            (false, Shown::Hover | Shown::Focus) => Some(hover),
            (false, Shown::Pressed) => Some(pressed),
            _ => None,
        };
        let edge = if self.shown == Shown::Focus && !self.disabled { c.accent } else { edge };
        let height = self.size.height();
        let trailing = match self.leads {
            Leads::Here => None,
            Leads::Opens => Some(IconName::ChevronRight),
            Leads::Away => Some(IconName::External),
        };
        let focused = self.shown == Shown::Focus && !self.disabled;
        let selector = self.id.to_string();
        let drawn = div()
            .id(self.id)
            .debug_selector(move || selector)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(space::S1_5)
            .h(px(height))
            .px(self.size.padding())
            .when(trailing.is_some(), |d| d.pr(self.size.padding() - px(3.)))
            .rounded(radius::NAV)
            .border_1()
            .border_color(edge)
            .when_some(fill, |d, fill| d.bg(fill))
            .text_ui(self.size.type_size())
            .medium()
            .text_color(text)
            .whitespace_nowrap()
            .when(!self.disabled, |d| d.cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
            .children(self.icon.map(|icon| Icon::new(icon).size(IconSize::Nav).color(mark)))
            .child(self.label)
            .children(trailing.map(|icon| Icon::new(icon).size(IconSize::Nav).color(if self.removes || self.disabled { mark } else { c.text_muted })));
        // Focused from the keys: its accent edge, and a ring 2 px out (drawn around it, since a
        // clear button would show a shadow's fill through itself).
        if focused {
            return div().flex_none().m(px(-3.)).p(px(1.)).rounded(radius::NAV + px(3.)).border_2().border_color(c.focus_ring).child(drawn).into_any_element();
        }
        drawn.into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// 2. The list row
// ---------------------------------------------------------------------------------------------

/// One row: before (a tile, a mark), its title over its line, after (a value, a control, a
/// button), and what shows only under the pointer (between its line and what's after).
struct Row {
    id: String,
    before: Option<AnyElement>,
    title: SharedString,
    line: Option<SharedString>,
    after: Vec<AnyElement>,
    on_hover: Vec<AnyElement>,
    hovered: bool,
}

fn row(id: &str, title: &str) -> Row {
    Row { id: format!("pieces-row-{id}"), before: None, title: SharedString::from(title.to_owned()), line: None, after: Vec::new(), on_hover: Vec::new(), hovered: false }
}

impl Row {
    fn line(mut self, line: &str) -> Self {
        self.line = Some(SharedString::from(line.to_owned()));
        self
    }
    fn before(mut self, element: impl IntoElement) -> Self {
        self.before = Some(element.into_any_element());
        self
    }
    fn after(mut self, element: impl IntoElement) -> Self {
        self.after.push(element.into_any_element());
        self
    }
    fn on_hover(mut self, element: impl IntoElement) -> Self {
        self.on_hover.push(element.into_any_element());
        self
    }
    fn hovered(mut self) -> Self {
        self.hovered = true;
        self
    }

    fn draw(self, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let group = SharedString::from(format!("{}-group", self.id));
        let selector = self.id.clone();
        let hovered = self.hovered;
        let on_hover = (!self.on_hover.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S2)
                .when(!hovered, |d| d.invisible().group_hover(group.clone(), |s| s.visible()))
                .children(self.on_hover)
        });
        div()
            .id(SharedString::from(self.id))
            .group(group.clone())
            .debug_selector(move || selector)
            .w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .py(space::S4)
            .children(self.before)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.title))
                    .children(self.line.map(|line| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))),
            )
            .children(on_hover)
            .child(div().flex().flex_none().items_center().gap(space::S3).children(self.after))
            .into_any_element()
    }
}

/// A value at a row's end, as Storage shows sizes.
fn value(words: &str, cx: &App) -> AnyElement {
    div().text_ui(TypeSize::Body).text_color(cx.theme().colors.text_muted).child(words.to_owned()).into_any_element()
}

/// What kind of thing a row is, in a tile of its own (as the Vault's rows have it).
fn tile(icon: IconName, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div().flex().flex_none().items_center().justify_center().size(px(28.)).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(icon).size(IconSize::Nav).color(c.icon)).into_any_element()
}

/// A setting's menu, as Settings draws one today (what's chosen, and its chevrons).
fn menu(shown: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .items_center()
        .gap(space::S2)
        .min_w(px(140.))
        .h(px(28.))
        .px(space::S3)
        .rounded(radius::NAV)
        .border_1()
        .border_color(c.border_strong)
        .bg(c.card)
        .child(div().flex_1().text_ui(TypeSize::Body).text_color(c.text).child(shown.to_owned()))
        .child(div().flex().flex_col().child(Icon::new(IconName::ChevronUp).size(IconSize::Indicator).color(c.icon)).child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.icon)))
        .into_any_element()
}

/// Choices side by side, as Settings draws a few today (the chosen one raised).
fn segments(choices: &[&str], chosen: usize, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let shadow = cx.theme().card_shadow();
    div()
        .flex()
        .items_center()
        .gap(space::S0_5)
        .p(px(2.))
        .rounded(radius::NAV)
        .bg(c.element)
        .children(choices.iter().enumerate().map(|(ix, choice)| {
            div()
                .px(space::S3)
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(radius::SMALL)
                .text_ui(TypeSize::Small)
                .when(ix == chosen, |d| d.bg(c.element_raised).text_color(c.text).medium().shadow(shadow.clone()))
                .when(ix != chosen, |d| d.text_color(c.text_muted))
                .child(choice.to_string())
        }))
        .into_any_element()
}

/// A number field with its unit and common values, as Settings draws one today.
fn field(shown: &str, unit: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .items_center()
        .gap(space::S2)
        .w(px(140.))
        .h(px(28.))
        .pl(space::S3)
        .pr(space::S1)
        .rounded(radius::NAV)
        .border_1()
        .border_color(c.border_strong)
        .bg(c.card)
        .child(div().flex_1().text_ui(TypeSize::Body).text_color(c.text).child(shown.to_owned()))
        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(unit.to_owned()))
        .child(div().size(px(20.)).flex().items_center().justify_center().child(Icon::new(IconName::ChevronDown).size(IconSize::Nav).color(c.icon)))
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// 3. The section header
// ---------------------------------------------------------------------------------------------

/// Every group's heading: its title, how many beside it, a line under it, and at its end what
/// acts on the whole group.
struct Header {
    title: SharedString,
    count: Option<SharedString>,
    note: Option<SharedString>,
    end: Option<AnyElement>,
}

fn header(title: &str) -> Header {
    Header { title: SharedString::from(title.to_owned()), count: None, note: None, end: None }
}

impl Header {
    fn count(mut self, count: &str) -> Self {
        self.count = Some(SharedString::from(count.to_owned()));
        self
    }
    fn note(mut self, note: &str) -> Self {
        self.note = Some(SharedString::from(note.to_owned()));
        self
    }
    fn end(mut self, element: impl IntoElement) -> Self {
        self.end = Some(element.into_any_element());
        self
    }

    fn draw(self, layout: Layout, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .pb(if layout == Layout::Lines { space::S1 } else { space::S3 })
            .flex()
            .items_end()
            .gap(space::S3)
            .when(layout == Layout::Lines, |d| d.pb(space::S3).border_b_1().border_color(c.border_strong))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(space::S2)
                            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.title))
                            .children(self.count.map(|count| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(count))),
                    )
                    .children(self.note.map(|note| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(note))),
            )
            .children(self.end)
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// 4. The empty state
// ---------------------------------------------------------------------------------------------

/// What's there when there's nothing, or when it can't be done from here: what's so, then what
/// can be done (its actions, or the words say where). Never a disabled button alone.
struct Empty {
    icon: Option<IconName>,
    words: SharedString,
    then: Option<SharedString>,
    actions: Vec<Button>,
    /// Filling a whole view, centred (a list or a panel with nothing in it at all).
    whole: bool,
}

fn empty(words: &str) -> Empty {
    Empty { icon: None, words: SharedString::from(words.to_owned()), then: None, actions: Vec::new(), whole: false }
}

impl Empty {
    fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }
    fn then(mut self, then: &str) -> Self {
        self.then = Some(SharedString::from(then.to_owned()));
        self
    }
    fn action(mut self, action: Button) -> Self {
        self.actions.push(action);
        self
    }
    fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    fn draw(self, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let actions: Vec<AnyElement> = self.actions.into_iter().map(|action| action.draw(cx)).collect();
        if self.whole {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S2)
                .py(space::S8)
                .text_center()
                .children(self.icon.map(|icon| div().mb(space::S1).flex().items_center().justify_center().size(px(36.)).rounded(radius::PILL).bg(c.sunken).child(Icon::new(icon).size(IconSize::Medium).color(c.icon))))
                .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.words))
                .children(self.then.map(|then| div().max_w(px(380.)).text_ui(TypeSize::Small).text_color(c.text_muted).child(then)))
                .when(!actions.is_empty(), |d| d.child(div().pt(space::S2).flex().gap(space::S2).children(actions)))
                .into_any_element();
        }
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(space::S3)
            .py(space::S4)
            .children(self.icon.map(|icon| div().flex_none().w(px(28.)).flex().justify_center().child(Icon::new(icon).size(IconSize::Nav).color(c.text_muted))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(self.words))
                    .children(self.then.map(|then| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(then))),
            )
            .child(div().flex().flex_none().items_center().gap(space::S2).children(actions))
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// A group: its header, then its rows in the layout's way.
// ---------------------------------------------------------------------------------------------

fn group(header: Header, rows: Vec<AnyElement>, layout: Layout, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let count = rows.len();
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        let last = ix + 1 == count;
        div().when(!last, |d| d.border_b_1().border_color(c.border)).child(row)
    });
    let body = match layout {
        Layout::Cards => div().flex().flex_col().px(space::S5).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).children(rows),
        Layout::Lines => div().flex().flex_col().children(rows),
    };
    div().pt(if layout == Layout::Lines { space::S10 } else { space::S8 }).child(header.draw(layout, cx)).child(body).into_any_element()
}

// ---------------------------------------------------------------------------------------------
// mini-local › Storage
// ---------------------------------------------------------------------------------------------

/// The page's groups, as mini-local's box describes Storage (its words), drawn with the pieces.
fn storage(layout: Layout, cx: &App) -> Vec<AnyElement> {
    let c = &cx.theme().colors;
    let parts: [(&str, f32, &str); 7] = [
        ("Sessions", 1.21, "1.2 GB"),
        ("Worktrees", 5.63, "5.6 GB"),
        ("What agents made", 0.42, "420 MB"),
        ("Browser", 0.30, "300 MB"),
        ("Library", 0.64, "640 MB"),
        ("Logs", 0.05, "47 MB"),
        ("Other", 1.2, "1.2 GB"),
    ];
    let color = |ix: usize| if ix + 1 == parts.len() { c.text_faint } else { c.art.parts[ix % c.art.parts.len()] };
    let bar = div()
        .h(px(10.))
        .w_full()
        .flex()
        .gap(px(2.))
        .rounded(radius::PILL)
        .overflow_hidden()
        .bg(c.border)
        .children(parts.iter().enumerate().map(|(ix, (_, share, _))| div().h_full().flex_basis(relative(*share / 9.45)).min_w(px(3.)).bg(color(ix))));
    let legend = div().flex().flex_wrap().gap_x(space::S6).gap_y(space::S2).children(parts.iter().enumerate().map(|(ix, (title, _, words))| {
        div()
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .child(div().flex().items_center().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted).child(div().size(px(8.)).rounded(radius::PILL).bg(color(ix))).child(title.to_string()))
            .child(div().pl(px(14.)).text_ui(TypeSize::Small).text_color(c.text).child(words.to_string()))
    }));
    let used = div().py(space::S4).flex().flex_col().gap(space::S3).child(
        div()
            .flex()
            .items_center()
            .gap(space::S3)
            .child(div().flex_1().text_ui(TypeSize::Body).medium().text_color(c.text).child("9.4 GB used by Kuvo"))
            .child(button("refresh", "Refresh").icon(IconName::Refresh).draw(cx)),
    )
    .child(bar)
    .child(legend);

    let folder = |id: &str, title: &str, line: &str, size: &str, hovered: bool| {
        let row = row(id, title).line(line).before(tile(IconName::Folder, cx)).on_hover(button(&format!("{id}-copy"), "Copy Path").icon(IconName::Copy).draw(cx)).after(value(size, cx));
        if hovered { row.hovered().draw(cx) } else { row.draw(cx) }
    };
    vec![
        group(
            header("Space Used").note("What Kuvo keeps on mini-local."),
            vec![used.into_any_element()],
            layout,
            cx,
        ),
        group(
            header("Storage by Folder").count("2"),
            vec![
                folder("home", "Kuvo’s folder", "~/.kuvo-code", "9.4 GB", false),
                folder("trees", "3 worktrees in", "~/Projects/.worktrees", "5.6 GB", false),
                empty("Finder on this Mac can’t open folders on mini-local.")
                    .icon(IconName::Computer)
                    .then("Open a terminal there to look inside, or copy a folder’s path.")
                    .action(button("terminal", "Open Terminal").away())
                    .draw(cx),
            ],
            layout,
            cx,
        ),
        group(
            header("What Agents Made"),
            vec![
                row("copies", "Copies of what agents made").line("Each version of the files agents write or change, so you can see what changed and put one back.").after(value("420 MB", cx)).draw(cx),
                row("budget", "Older versions keep up to").line("Past it, the oldest go first. The newest version of each file always stays.").after(field("1", "GB", cx)).draw(cx),
                row("older", "Older versions").line("805 MB now.").after(button("clear", "Clear…").removes().draw(cx)).draw(cx),
            ],
            layout,
            cx,
        ),
        group(
            header("Clean Up"),
            vec![
                row("age", "Sessions not used for").after(segments(&["30 days", "90 days", "A year"], 1, cx)).draw(cx),
                empty("No sessions older than 90 days.").then("Pinned sessions, bots’ sessions and ones at work always stay.").draw(cx),
                row("logs", "Logs").line("47 MB now. What Kuvo and its engine write down as they run, to find what went wrong.").after(button("logs", "Delete…").removes().draw(cx)).draw(cx),
            ],
            layout,
            cx,
        ),
        group(
            header("Manage"),
            vec![
                row("worktrees", "Worktrees").line("Sessions’ own copies of a project, and where they go.").after(button("worktrees", "Manage").opens().draw(cx)).draw(cx),
                row("archived", "Archived Sessions").line("Bring sessions back, or delete them for good.").after(button("archived", "Manage").opens().draw(cx)).draw(cx),
            ],
            layout,
            cx,
        ),
    ]
}

/// Settings' own sidebar, as the app draws it (its real rows), mini-local open.
fn sidebar(cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let topics = [
        ("General", IconName::Settings),
        ("Appearance", IconName::Sun),
        ("Notifications", IconName::Bell),
        ("Keyboard", IconName::Grid),
        ("Agents", IconName::Bot),
        ("Privacy", IconName::Shield),
        ("Updates", IconName::Download),
    ];
    let computers = [("This Mac", IconName::Computer, true, false), ("mini-local", IconName::Computer, true, true), ("hetzner", IconName::Server, false, false)];
    let dot = |on: bool| div().size(px(7.)).rounded(radius::PILL).bg(if on { c.success } else { c.text_faint });
    div()
        .w(px(272.))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(c.sidebar)
        .border_r_1()
        .border_color(c.border)
        .child(
            div()
                .px(space::S3)
                .pt(space::S3)
                .pb(space::S3)
                .flex()
                .flex_col()
                .gap(space::S2)
                .child(div().pl(space::S1).h(px(36.)).flex().items_center().text_role(TextRole::PaneTitle).text_color(c.text).child("Settings"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .h(px(36.))
                        .mx(space::S1)
                        .px(space::S3)
                        .rounded(radius::POPOVER)
                        .bg(c.background)
                        .border_1()
                        .border_color(c.border)
                        .child(Icon::new(IconName::Search).color(c.icon))
                        .child(div().text_ui(TypeSize::Body).text_color(c.text_faint).child("Search")),
                ),
        )
        .child(
            div()
                .px(space::S2)
                .flex()
                .flex_col()
                .children(topics.iter().map(|(title, icon)| div().pb(space::S0_5).child(NavRow::new(SharedString::from(format!("pieces-topic-{title}")), *title).icon(*icon)).into_any_element()))
                .child(div().pt(space::S2).child(SectionHeader::new("pieces-computers", "Computers")))
                .children(computers.iter().map(|(name, icon, on, open)| {
                    div()
                        .pb(space::S0_5)
                        .child(
                            NavRow::new(SharedString::from(format!("pieces-computer-{name}")), *name)
                                .icon(*icon)
                                .muted(!on)
                                .trailing(div().flex().items_center().gap(space::S2).when(!on, |d| d.child(div().text_role(TextRole::Meta).text_color(c.text_faint).child("away"))).child(dot(*on)))
                                .selected(*open),
                        )
                        .into_any_element()
                })),
        )
        .into_any_element()
}

/// The page's head: the computer's name and kind, and its tabs, Storage open.
fn head(cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let tabs = ["Overview", "Accounts", "Agents", "Permissions", "Projects", "Browser", "Vault", "Storage", "Advanced"];
    div()
        .pt(space::S8)
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(div().flex().items_baseline().gap(space::S2).child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("mini-local")).child(div().text_ui(TypeSize::Body).text_color(c.text_faint).child("· Mac")))
        .child(div().flex().flex_wrap().gap(space::S1).border_b_1().border_color(c.border).children(tabs.iter().map(|tab| {
            let chosen = *tab == "Storage";
            div()
                .px(space::S2)
                .pb(space::S2)
                .mb(px(-1.))
                .text_ui(TypeSize::Small)
                .border_b_2()
                .when(chosen, |d| d.border_color(c.text).text_color(c.text).medium())
                .when(!chosen, |d| d.border_color(gpui::transparent_black()).text_color(c.text_muted))
                .child(tab.to_string())
        })))
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// The pieces' states
// ---------------------------------------------------------------------------------------------

fn label(words: &str, cx: &App) -> AnyElement {
    div().w(px(150.)).flex_none().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(words.to_owned()).into_any_element()
}

fn line_of(name: &str, items: Vec<AnyElement>, cx: &App) -> AnyElement {
    div().flex().items_center().gap(space::S4).py(space::S2).child(label(name, cx)).child(div().flex().flex_wrap().items_center().gap(space::S3).children(items)).into_any_element()
}

fn states(cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let shown = [("Rest", Shown::Rest), ("Hover", Shown::Hover), ("Pressed", Shown::Pressed), ("Focus", Shown::Focus)];
    let each = |make: &dyn Fn() -> Button| -> Vec<AnyElement> {
        let mut drawn: Vec<AnyElement> = shown.iter().map(|(_, look)| make().shown(*look).draw(cx)).collect();
        drawn.push(make().disabled().draw(cx));
        drawn
    };
    let heads = || {
        let mut heads: Vec<AnyElement> = shown.iter().map(|(name, _)| div().w(px(132.)).text_ui(TypeSize::Caption).text_color(c.text_faint).child(name.to_string()).into_any_element()).collect();
        heads.push(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Off").into_any_element());
        heads
    };
    let fixed = |items: Vec<AnyElement>| items.into_iter().map(|item| div().w(px(132.)).flex().child(item).into_any_element()).collect::<Vec<_>>();
    let section = |title: &str, note: &str, body: AnyElement| {
        div().pt(space::S8).child(header(title).note(note).draw(Layout::Lines, cx)).child(div().pt(space::S3).child(body)).into_any_element()
    };
    let buttons = div()
        .flex()
        .flex_col()
        .child(line_of("", fixed(heads()), cx))
        .child(line_of("Does it here", fixed(each(&|| button("s-clear", "Refresh"))), cx))
        .child(line_of("Takes something away", fixed(each(&|| button("s-delete", "Delete…").removes())), cx))
        .child(line_of("Opens a page under", fixed(each(&|| button("s-manage", "Manage").opens())), cx))
        .child(line_of("Goes somewhere else", fixed(each(&|| button("s-open", "Open Terminal").away())), cx))
        .child(line_of("Sizes", vec![button("s-24", "Small · 24").size(Size::Small).draw(cx), button("s-28", "Row · 28").draw(cx), button("s-32", "Sheet · 32").size(Size::Medium).draw(cx)], cx))
        .child(line_of(
            "Its confirmation",
            vec![
                kuvo_ui::button::Button::new("s-cancel", "Cancel").into_any_element(),
                kuvo_ui::button::Button::new("s-confirm", "Delete").destructive().into_any_element(),
            ],
            cx,
        ))
        .child(line_of("Shorter words", vec![div().flex().flex_col().gap(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).children([
            "Clean Up Old Sessions… → Delete…  (the row says which; its confirmation says Delete)",
            "Delete Logs… → Delete…",
            "Remove Unused Worktrees… → Remove…",
            "Remove Kuvo from mini-local… → Remove Kuvo…  (the row is “Take Kuvo off mini-local”)",
            "Copy Diagnostics → Copy",
        ].map(|words| div().child(words))).into_any_element()], cx));
    let rows = div()
        .flex()
        .flex_col()
        .child(row("s-plain", "Logs").line("47 MB now.").after(button("s-plain", "Delete…").removes().draw(cx)).draw(cx))
        .child(div().border_t_1().border_color(c.border).child(row("s-tile", "Kuvo’s folder").line("~/.kuvo-code").before(tile(IconName::Folder, cx)).on_hover(button("s-copy", "Copy Path").icon(IconName::Copy).draw(cx)).after(value("9.4 GB", cx)).draw(cx)))
        .child(div().border_t_1().border_color(c.border).child(row("s-hover", "Kuvo’s folder · under the pointer").line("~/.kuvo-code").before(tile(IconName::Folder, cx)).on_hover(button("s-copy-2", "Copy Path").icon(IconName::Copy).shown(Shown::Hover).draw(cx)).after(value("9.4 GB", cx)).hovered().draw(cx)))
        .child(div().border_t_1().border_color(c.border).child(row("s-long", "A long title that runs on past where the row has room for it ends in an ellipsis rather than wrapping").line("Its line wraps instead, so the box’s words are never cut: Pinned sessions, bots’ sessions and ones at work always stay, whatever the age.").after(menu("90 days", cx)).draw(cx)));
    let headers = div()
        .flex()
        .flex_col()
        .gap(space::S6)
        .child(div().child(header("Clean Up").draw(Layout::Cards, cx)).child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Cards: the card is the group's edge")))
        .child(div().child(header("Storage by Folder").count("2").note("What Kuvo keeps on mini-local.").end(button("s-head-refresh", "Refresh").icon(IconName::Refresh).draw(cx)).draw(Layout::Lines, cx)).child(div().pt(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child("Lines: a stronger line under the heading; how many, a note and an action for the whole group are optional")));
    let empties = div()
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(div().px(space::S5).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).child(empty("No sessions older than 90 days.").then("Pinned sessions, bots’ sessions and ones at work always stay.").draw(cx)))
        .child(div().px(space::S5).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).child(empty("No unused worktrees.").then("A worktree is unused once everything in it is committed and its sessions are archived.").action(button("s-trees", "Show Worktrees").opens()).draw(cx)))
        .child(div().px(space::S5).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).child(empty("Finder on this Mac can’t open folders on mini-local.").icon(IconName::Computer).then("Open a terminal there to look inside, or copy a folder’s path.").action(button("s-term", "Open Terminal").away()).draw(cx)))
        .child(div().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).child(empty("No worktrees yet").icon(IconName::Branch).then("A session gets its own copy of a project when you choose Worktree in its composer.").action(button("s-new", "New Session").size(Size::Medium)).whole().draw(cx)));
    div()
        .flex()
        .flex_col()
        .child(div().pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child("Four pieces, each state"))
        .child(section("1 · Button", "Outlined and clear at rest; it fills under the pointer. Off fades only its words and edge.", buttons.into_any_element()))
        .child(section("2 · List row", "Before, title over line, on hover, after. A line between rows.", rows.into_any_element()))
        .child(section("3 · Section header", "Every group has one.", headers.into_any_element()))
        .child(section("4 · Empty state", "What’s so, then what can be done. In a list, a row of its own; filling a view, centred.", empties.into_any_element()))
        .child(div().h(space::S10))
        .into_any_element()
}

impl Render for Pieces {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let page: Vec<AnyElement> = match self.draft {
            Draft::Page(layout) => std::iter::once(head(cx)).chain(storage(layout, cx)).chain(std::iter::once(div().h(space::S10).into_any_element())).collect(),
            Draft::States => vec![states(cx)],
        };
        div()
            .id("pieces")
            .size_full()
            .flex()
            .bg(c.background)
            .font_family(kuvo_ui::theme::UI_FONT)
            .child(sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(if self.draft == Draft::States { 900. } else { 720. })).flex().flex_col().children(page)))
    }
}

/// The pictures: each draft in light and dark, `screens-pieces-<draft>-<appearance>.png`.
pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    for (slug, draft, height) in [
        ("pieces-a-cards", Draft::Page(Layout::Cards), 1440.),
        ("pieces-b-lines", Draft::Page(Layout::Lines), 1480.),
        ("pieces-states", Draft::States, 1980.),
    ] {
        if !only.is_empty() && !only.iter().any(|only| only == slug || only == "pieces") {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let window = cx.open_window(gpui::size(px(1280.), px(height)), |_, cx| cx.new(|_| Pieces { draft }))?;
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
