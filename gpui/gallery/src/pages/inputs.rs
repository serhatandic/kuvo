//! What people type in and pick with: the text input's frame, the search field, the segmented
//! control, option cards, the searchable picker list and the modal with bars, each in every state.

use gpui::{prelude::FluentBuilder as _, AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName, Modal, ModalWidth, OptionCard, OptionMark, PickerItem, PickerList, SearchField, Segment,
    Segmented, StyledType, TextField, TextInput, TypeSize, option_list,
    theme::space,
};

use crate::{Gallery, page as frame, section};

/// The fields on the page, kept between frames so they can be typed in.
pub struct Fields {
    pub empty: Entity<TextField>,
    pub typed: Entity<TextField>,
    pub focused: Entity<TextField>,
    pub off: Entity<TextField>,
    pub read_only: Entity<TextField>,
    pub error: Entity<TextField>,
    pub multi: Entity<TextField>,
    pub markdown: Entity<TextField>,
    pub markdown_source: Entity<TextField>,
    pub unit: Entity<TextField>,
    pub grows: Entity<TextField>,
    pub centered: Entity<TextField>,
    pub centered_typed: Entity<TextField>,
    pub key: Entity<TextField>,
    pub search_empty: Entity<TextField>,
    pub search_typed: Entity<TextField>,
    pub search_filled: Entity<TextField>,
    pub search_page: Entity<TextField>,
    pub search_link: Entity<TextField>,
    pub search_bare: Entity<TextField>,
    pub search_dense: Entity<TextField>,
    pub picker: Entity<TextField>,
    pub picker_inline: Entity<TextField>,
    pub picker_rows: gpui::UniformListScrollHandle,
    pub modal_name: Entity<TextField>,
}

fn field(cx: &mut Context<Gallery>, placeholder: &'static str, text: &'static str, set: impl FnOnce(&mut TextField, &mut Context<TextField>) + 'static) -> Entity<TextField> {
    cx.new(move |cx| {
        let mut f = TextField::new(cx).in_frame().placeholder(placeholder);
        if !text.is_empty() {
            f.set_text(text, cx);
        }
        set(&mut f, cx);
        f
    })
}

impl Fields {
    pub fn new(cx: &mut Context<Gallery>) -> Self {
        Self {
            empty: field(cx, "Project name", "", |_, _| {}),
            typed: field(cx, "Project name", "Studio", |_, _| {}),
            focused: field(cx, "Project name", "Research", |_, _| {}),
            off: field(cx, "Folder", "~/Projects/kuvo", |f, cx| f.set_disabled(true, cx)),
            read_only: field(cx, "Address", "https://kuvo.run/hooks/7f3a", |f, cx| f.set_read_only(true, cx)),
            error: field(cx, "you@example.com", "sam@example", |f, cx| f.set_error(Some("Add the part after the @, like example.com".into()), cx)),
            multi: cx.new(|cx| {
                let mut f = TextField::new(cx).in_frame().multi_line(2, 6).submits_on_enter(false).placeholder("What to do, when to do it, and what to report");
                f.set_text("Read the morning's issues and draft a summary for the team at 8:00.", cx);
                f
            }),
            markdown: cx.new(|cx| {
                let mut f = TextField::new(cx).multi_line(4, 8).markdown().submits_on_enter(false);
                f.set_text_at_start("# Morning brief\n\n- Check **new issues** and *open requests*.\n- Link to the [project](https://kuvo.run) and flag `urgent` items.\n\n```sh\ngit log --oneline -5\n```", cx);
                f
            }),
            markdown_source: cx.new(|cx| {
                let mut f = TextField::new(cx).in_frame().multi_line(2, 8).markdown_source().submits_on_enter(false);
                f.set_text_at_start("Every picture of a change starts with the phone.\n\n**Why:** most visitors are on one.", cx);
                f
            }),
            unit: field(cx, "", "30", |_, _| {}),
            grows: cx.new(|cx| {
                let mut f = TextField::new(cx).in_frame().multi_line(1, 4);
                f.set_text("Every Monday, tell me what changed in our repositories", cx);
                f
            }),
            centered: cx.new(|cx| TextField::new(cx).bare().title().centered().placeholder("Name (optional)")),
            centered_typed: cx.new(|cx| {
                let mut f = TextField::new(cx).bare().title().centered();
                f.set_text("Mira", cx);
                f
            }),
            key: cx.new(|cx| {
                let mut f = TextField::new(cx).in_frame().mono().masked().without_history().placeholder("Paste the key");
                f.set_text("sk-live-1234567890", cx);
                f
            }),
            search_empty: field(cx, "Search all settings…", "", |_, _| {}),
            search_typed: field(cx, "Search all settings…", "theme", |_, _| {}),
            search_filled: field(cx, "Search", "", |_, _| {}),
            search_page: field(cx, "Search, or paste a link", "", |_, _| {}),
            search_link: field(cx, "Search, or paste a link", "https://github.com/acme/agent-skills/tree/main/skills/pr-checklist", |_, _| {}),
            search_bare: field(cx, "Search models…", "opus", |_, _| {}),
            search_dense: field(cx, "Filter files…", "", |_, _| {}),
            picker: field(cx, "", "bu", |_, _| {}),
            picker_inline: field(cx, "Find an item", "", |_, _| {}),
            picker_rows: gpui::UniformListScrollHandle::new(),
            modal_name: field(cx, "Name", "Morning brief", |_, _| {}),
        }
    }
}

pub fn page(fields: &Fields, _window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Inputs",
        "One frame for every text field, one search, one segmented control, one set of option cards, one picker list and one modal with bars.",
        vec![
            section("Text input: empty, typed, focused, off, read-only, and with an error", text_inputs(fields, cx), cx),
            section("Text input: many lines, a unit, and a button inside", more_inputs(fields, cx), cx),
            section("A name in the middle, under a face: empty and typed", div().flex().gap(space::S6).child(div().flex_1().child(fields.centered.clone())).child(div().flex_1().child(fields.centered_typed.clone())).into_any_element(), cx),
            section("Markdown editor", fields.markdown.clone().into_any_element(), cx),
            section("Markdown edited where it’s read, so with no Preview", TextInput::new(&fields.markdown_source).multi_line(2).into_any_element(), cx),
            section("Search: framed (empty, typed with clear, searching), filled, bare (and accented), dense", searches(fields, cx), cx),
            section("Segmented control: default, small, icons, counts, full width, one off, all off", segmented(cx), cx),
            section("Stepper: in range, at the least, at the most", steppers(cx), cx),
            section("Option cards: a radio, picked, picked and destructive, off with why, checks, compact, and rows in a list", options(cx), cx),
            section("A page’s one big switch (round ends, a mark after its words), and option cards raised on a page of choices", raised(cx), cx),
            section("Picker list: choices with a highlight, a heading, a check and numbers; nothing matching; reading; couldn’t read", pickers(fields, cx), cx),
            section("Picker list: a line under a choice and a control at its end; in a dialog (inline)", more_pickers(fields, cx), cx),
            section("The window’s one search: taller rows, a face before each, what was typed in bold, notes at its foot", whole_search(fields, cx), cx),
            section("Modal with bars: title bar with close, a body that scrolls, a footer bar", modal(fields, cx), cx),
        ],
        cx,
    )
}

fn label(words: &'static str, cx: &App) -> impl IntoElement {
    div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(words)
}

fn labelled(words: &'static str, piece: impl IntoElement, cx: &App) -> AnyElement {
    div().flex().flex_col().flex_1().min_w_0().gap(space::S2).child(label(words, cx)).child(piece).into_any_element()
}

/// A piece at its own width, as in a row of a page (a column would stretch it).
fn own(piece: impl IntoElement) -> AnyElement {
    div().flex().child(piece).into_any_element()
}

fn row(children: Vec<AnyElement>) -> AnyElement {
    div().flex().items_start().gap(space::S5).children(children).into_any_element()
}

fn text_inputs(f: &Fields, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(row(vec![
            labelled("Empty: its placeholder", TextInput::new(&f.empty), cx),
            labelled("Typed in", TextInput::new(&f.typed), cx),
            labelled("Focused", TextInput::new(&f.focused), cx),
        ]))
        .child(row(vec![
            labelled("Off", TextInput::new(&f.off), cx),
            labelled("Read-only: selectable, not changed", TextInput::new(&f.read_only), cx),
            labelled("An error, said under it", TextInput::new(&f.error), cx),
        ]))
}

fn more_inputs(f: &Fields, cx: &App) -> impl IntoElement {
    row(vec![
        labelled("Many lines", TextInput::new(&f.multi).multi_line(2), cx),
        labelled("Takes a line more as it’s written", TextInput::new(&f.grows).grows().trailing(Button::new("in-grows-ask", "Ask").pill()), cx),
        labelled(
            "A unit",
            div().flex().child(TextInput::new(&f.unit).width(px(150.)).unit("seconds")),
            cx,
        ),
        labelled(
            "A button inside",
            TextInput::new(&f.key).mono().trailing(Button::icon_only("in-key-eye", IconName::Eye, "Show").ghost().size(ButtonSize::Small)),
            cx,
        ),
    ])
}

fn searches(f: &Fields, cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(row(vec![
            labelled("Framed, empty", SearchField::new("in-search-empty", &f.search_empty), cx),
            labelled("Framed, typed: clear", SearchField::new("in-search-typed", &f.search_typed).on_clear(|_, _, _| {}), cx),
            labelled("Framed, searching", SearchField::new("in-search-busy", &f.search_typed).busy(true), cx),
        ]))
        .child(row(vec![
            labelled("Filled: atop a sidebar", SearchField::new("in-search-filled", &f.search_filled).filled(), cx),
            labelled("Dense: a narrow panel", SearchField::new("in-search-dense", &f.search_dense).filled().dense(), cx),
            labelled(
                "Bare, accented: atop a popover",
                div().rounded(kuvo_ui::theme::radius::NAV).bg(c.elevated).border_1().border_color(c.border).child(SearchField::new("in-search-bare", &f.search_bare).bare().accented(true)),
                cx,
            ),
            labelled(
                "Bare header: beside a picker's column titles",
                div().rounded(kuvo_ui::theme::radius::NAV).bg(c.elevated).border_1().border_color(c.border).child(SearchField::new("in-search-header", &f.search_bare).bare().header()),
                cx,
            ),
        ]))
        .child(row(vec![
            labelled("A page’s field: searches, or takes a link", SearchField::new("in-search-page", &f.search_page).page(), cx),
            labelled("With a link: both its ends", SearchField::new("in-search-link", &f.search_link).page().mark(IconName::Link).on_clear(|_, _, _| {}), cx),
            labelled("Looking there", SearchField::new("in-search-looking", &f.search_link).page().busy(true).on_clear(|_, _, _| {}), cx),
        ]))
}

fn segmented(cx: &App) -> impl IntoElement {
    let words = |chosen: usize| ["Day", "Week", "Month"].into_iter().enumerate().map(move |(ix, w)| Segment::new(w).selected(ix == chosen).on_click(|_, _, _| {}));
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(row(vec![
            labelled("Default", own(Segmented::new("in-seg-default").segments(words(1))), cx),
            labelled("Small", own(Segmented::new("in-seg-small").small().segments(words(0))), cx),
            labelled(
                "Icons only",
                own(Segmented::new("in-seg-icons")
                    .small()
                    .segment(Segment::icon_only(IconName::Grid, "Grid").selected(true))
                    .segment(Segment::icon_only(IconName::List, "List").on_click(|_, _, _| {}))),
                cx,
            ),
        ]))
        .child(row(vec![
            labelled(
                "Counts, full width",
                Segmented::new("in-seg-counts")
                    .small()
                    .full_width()
                    .segment(Segment::new("Running").detail("3").selected(true))
                    .segment(Segment::new("Waiting").detail("1").on_click(|_, _, _| {}))
                    .segment(Segment::new("Finished").detail("12").on_click(|_, _, _| {})),
                cx,
            ),
            labelled(
                "One off",
                own(Segmented::new("in-seg-one-off")
                    .segment(Segment::new("Ask").selected(true))
                    .segment(Segment::new("Auto").on_click(|_, _, _| {}))
                    .segment(Segment::new("Full Access").disabled(true))),
                cx,
            ),
            labelled("All off", own(Segmented::new("in-seg-off").disabled(true).segments(words(2))), cx),
        ]))
}

fn steppers(cx: &App) -> impl IntoElement {
    row(vec![
        labelled("In range", own(kuvo_ui::Stepper::new("in-stepper-mid", 3, 1, 10).counted("computers").on_change(|_, _, _| {})), cx),
        labelled("At the least", own(kuvo_ui::Stepper::new("in-stepper-least", 1, 1, 10).counted("computers").on_change(|_, _, _| {})), cx),
        labelled("At the most", own(kuvo_ui::Stepper::new("in-stepper-most", 10, 1, 10).counted("computers").at_most("An account has up to 10").on_change(|_, _, _| {})), cx),
        labelled("Large, beside a large button", own(kuvo_ui::Stepper::new("in-stepper-large", 2, 1, 10).large().counted("computers").on_change(|_, _, _| {})), cx),
    ])
}

fn raised(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let card = |id: &'static str, name: &'static str, price: &'static str, steps: u32, picked: bool, chip: Option<kuvo_ui::Chip>| {
        div().flex_1().min_w_0().child(
            OptionCard::new(id, name)
                .mark(OptionMark::None)
                .raised()
                .selected(picked)
                .when_some(chip, |card, chip| card.title_end(chip))
                .description("For a few agents at a time.")
                .below(div().flex().items_center().gap(space::S2).child(div().flex_1().text_ui(TypeSize::Title).medium().text_color(c.text).child(price)).child(kuvo_ui::Meter::steps(steps, 4)))
                .on_click(|_, _, _| {}),
        )
    };
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(own(
            Segmented::new("in-seg-pill")
                .pill()
                .segment(Segment::new("Monthly").selected(true).on_click(|_, _, _| {}))
                .segment(Segment::new("Yearly").trailing(kuvo_ui::Chip::new("in-seg-saving", "2 months free").small().pill().strong().tone(kuvo_ui::ChipTone::Success)).on_click(|_, _, _| {})),
        ))
        .child(
            div()
                .flex()
                .gap(space::S5)
                .child(card("in-raised-1", "Small", "$19", 1, false, None))
                .child(card("in-raised-2", "Medium", "$49", 2, true, Some(kuvo_ui::Chip::new("in-raised-rec", "Recommended").small().pill().strong().tone(kuvo_ui::ChipTone::Accent).solid())))
                .child(card("in-raised-3", "Large", "$99", 4, false, Some(kuvo_ui::Chip::new("in-raised-sold", "Sold out").small().pill().strong().quiet()))),
        )
}

fn options(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(row(vec![
            labelled("A radio", OptionCard::new("in-opt-1", "Unlink").description("Studio leaves your setup. Its sessions stay on it.").on_click(|_, _, _| {}), cx),
            labelled("Picked", OptionCard::new("in-opt-2", "Keep my data").description("Kuvo goes; your sessions and bots stay.").title_end("1.2 GB").selected(true).on_click(|_, _, _| {}), cx),
        ]))
        .child(row(vec![
            labelled("Picked, destructive", OptionCard::new("in-opt-3", "Unlink + wipe").description("Removes Studio now, then erases Kuvo there.").selected(true).danger(true).on_click(|_, _, _| {}), cx),
            labelled(
                "Off, with why",
                OptionCard::new("in-opt-4", "Remove everything")
                    .description("Kuvo and all its data.")
                    .disabled(true)
                    .below(div().text_ui(TypeSize::Small).text_color(c.warning).child("Finish the update first.")),
                cx,
            ),
        ]))
        .child(row(vec![
            labelled(
                "Checks, compact, side by side",
                div()
                    .flex()
                    .gap(space::S3)
                    .child(div().flex_1().child(OptionCard::new("in-opt-5", "Morning brief").mark(OptionMark::Check).compact().description("Mail at 8:00").selected(true).on_click(|_, _, _| {})))
                    .child(div().flex_1().child(OptionCard::new("in-opt-6", "Repo watcher").mark(OptionMark::Check).compact().description("New issues").on_click(|_, _, _| {})))
                    .child(div().flex_1().min_w_0().child(OptionCard::new("in-opt-7", "Release notes").mark(OptionMark::None).compact().one_line().description("Writes up each release in plain words for the people who use it").on_click(|_, _, _| {}))),
                cx,
            ),
            labelled(
                "Rows in a list",
                option_list(cx)
                    .child(OptionCard::row("in-opt-r1", "Mini", false).first(true).description("Online · Kuvo 0.8").selected(true).on_click(|_, _, _| {}))
                    .child(OptionCard::row("in-opt-r2", "MacBook", false).description("Online · Kuvo 0.8").on_click(|_, _, _| {}))
                    .child(OptionCard::row("in-opt-r3", "Studio", true).description("Away since 9:12").disabled(true)),
                cx,
            ),
        ]))
}

fn pickers(f: &Fields, cx: &App) -> impl IntoElement {
    let items = vec![
        PickerItem::new("in-pick-bug", "Bug").header("Labels").leading_icon(IconName::Warning).checked(true).number(1).on_click(|_, _, _| {}),
        PickerItem::new("in-pick-build", "Build").leading_icon(IconName::Terminal).number(2).detail("4").on_click(|_, _, _| {}),
        PickerItem::new("in-pick-make", "Make “bu”").header("New").leading_icon(IconName::Plus).number(3).on_click(|_, _, _| {}),
    ];
    let picker = |list: PickerList| own(list.w(px(300.)));
    div()
        .flex()
        .flex_col()
        .gap(space::S5)
        .child(row(vec![
            labelled("Choices", picker(PickerList::new("in-picker").search(SearchField::new("in-picker-search", &f.picker).bare()).items(items).highlighted(Some(1))), cx),
            labelled("Nothing matches", picker(PickerList::new("in-picker-empty").items(Vec::new()).empty("Nothing matches.")), cx),
        ]))
        .child(row(vec![
            labelled("Reading", picker(PickerList::new("in-picker-loading").loading("Reading labels…")), cx),
            labelled("Couldn’t read", picker(PickerList::new("in-picker-failed").failed("Couldn’t read the labels: the Mini is offline.")), cx),
        ]))
        .child(row(vec![labelled(
            "Hundreds, drawn as they scroll, with what’s always there under them",
            picker(
                PickerList::new("in-picker-long")
                    .search(SearchField::new("in-picker-long-search", &f.picker).bare().header())
                    .rows(300, &f.picker_rows, |at, _, _| match at % 100 {
                        0 => PickerItem::heading(format!("in-pick-on-{at}"), ["This Mac", "studio-mini", "lab"][at / 100]),
                        ix => PickerItem::new(format!("in-pick-long-{at}"), format!("Project {ix}")).leading_icon(IconName::Folder).highlighted(at == 2).on_click(|_, _, _| {}),
                    })
                    .headings(vec![(0, "This Mac".into()), (100, "studio-mini".into()), (200, "lab".into())])
                    .height(px(248.))
                    .under([
                        PickerItem::new("in-pick-long-new", "New Project…").leading_icon(IconName::Plus).detail("⌘O").on_click(|_, _, _| {}),
                        PickerItem::new("in-pick-long-none", "No project").leading_icon(IconName::Message).detail("a chat").checked(true).on_click(|_, _, _| {}),
                    ]),
            ),
            cx,
        )]))
}

/// The window's one search, over everything.
fn whole_search(f: &Fields, cx: &App) -> impl IntoElement {
    let face = |icon: IconName| div().size(px(24.)).flex().flex_none().items_center().justify_center().child(kuvo_ui::Icon::new(icon));
    let hit = |id: &'static str, title: &'static str, icon: IconName| PickerItem::new(id, title).leading(face(icon)).on_click(|_, _, _| {});
    let items = vec![
        hit("in-find-bot", "Pin Keeper", IconName::Bot).header("Bots and group chats").detail("mini-local").found(vec![0..3], Vec::new(), Vec::new()),
        hit("in-find-session", "Pinned sessions come back", IconName::Message).header("Sessions").line("Started by Kuvo Foreman").detail("kuvo-ai").found(vec![0..3], Vec::new(), Vec::new()),
        PickerItem::new("in-find-beyond", "And 12 more. Type more to narrow it down.").quiet(),
        hit("in-find-item", "A pinned page has two columns too many, and a very long name that is cut short", IconName::Queue).header("Work Queue").detail("#1234").found(vec![2..5], Vec::new(), Vec::new()),
    ];
    let search = PickerList::new("in-find")
        .roomy()
        .spoken("Results")
        .w(px(520.))
        .search(SearchField::new("in-find-search", &f.picker).roomy().busy(true))
        .items(items)
        .highlighted(Some(1))
        .foot(kuvo_ui::PickerLine::new("in-find-looking", "Looking in conversations…").note(IconName::Computer).tone(kuvo_ui::LineTone::Busy))
        .foot(kuvo_ui::PickerLine::new("in-find-away", "hetzner isn’t answering. Its conversations aren’t in here.").note(IconName::Computer));
    row(vec![labelled("The window’s search", own(search), cx)])
}

fn more_pickers(f: &Fields, cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let star = |on: bool| Button::icon_only(if on { "in-pick-star-on" } else { "in-pick-star" }, if on { IconName::StarFilled } else { IconName::Star }, "Favourite").ghost().size(ButtonSize::Small);
    let lines = vec![
        PickerItem::new("in-pick-session", "Fix the sign-up form").leading_icon(IconName::Message).detail("Session").line("…the email was taken when the invitation…").on_click(|_, _, _| {}),
        PickerItem::new("in-pick-opus", "Claude Opus 5.5").leading_icon(IconName::Sparkle).checked(true).trailing(star(true)).on_click(|_, _, _| {}),
        PickerItem::new("in-pick-sonnet", "Claude Sonnet 5.5").leading_icon(IconName::Sparkle).trailing(star(false)).on_click(|_, _, _| {}),
        PickerItem::new("in-pick-account", "Work account").leading_icon(IconName::Globe).line("sam@example.com").trailing(kuvo_ui::Icon::new(IconName::ChevronRight).color(c.text_muted)).on_click(|_, _, _| {}),
    ];
    let inline = vec![
        PickerItem::new("in-pick-231", "#231 Dark mode for the settings page").on_click(|_, _, _| {}),
        PickerItem::new("in-pick-234", "#234 Sign-up form wipes on a taken email").on_click(|_, _, _| {}),
        PickerItem::new("in-pick-243", "#243 Wake-ups list the computer they run on").on_click(|_, _, _| {}),
    ];
    row(vec![
        labelled("A line under, a control at the end", own(PickerList::new("in-picker-lines").w(px(320.)).items(lines).highlighted(Some(1))), cx),
        labelled(
            "Inline, in a dialog",
            own(
                Modal::new("in-picker-dialog", "Link Item")
                    .w(px(420.))
                    .close("in-picker-dialog-x", |_, _, _| {})
                    .child(PickerList::new("in-picker-inline").inline().max_height(px(200.)).search(SearchField::new("in-picker-inline-search", &f.picker_inline)).items(inline)),
            ),
            cx,
        ),
    ])
}

fn modal(f: &Fields, cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    Modal::new("in-modal", "New Wake-Up")
        .bars()
        .width(ModalWidth::Large)
        .description("A bot wakes at the time you pick and does what you write here.")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Name"))
                .child(TextInput::new(&f.modal_name)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Repeats"))
                .child(
                    Segmented::new("in-modal-repeat")
                        .full_width()
                        .segment(Segment::new("Once").on_click(|_, _, _| {}))
                        .segment(Segment::new("Every day").selected(true))
                        .segment(Segment::new("Weekdays").on_click(|_, _, _| {})),
                ),
        )
        .footer_start(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Runs on the Mini"))
        .button(Button::new("in-modal-cancel", "Cancel"))
        .button(Button::new("in-modal-save", "Save").primary())
}
