use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, Pixels, div, px};
use kuvo_ui::{
    ActiveTheme, Button, Card, Divider, Icon, ListHeader, Notice, Tone, ButtonSize, IconName, StyledType, TypeSize,
    row::{ListRow, NavRow, RowState, SectionHeader},
    small::{Avatar, Chip, ChipTone, count_badge, point, status_dot},
    theme::{radius, space},
    IconSize,
};

use crate::{row_card, Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Rows and lists",
        "Sidebar rows wash under the pointer and fill when selected; badges, times and status sit at the end. Card lists divide rows with hairlines.",
        vec![
            section("A sidebar, and a card of accounts", body(cx), cx),
            section("Pinned bots and group chats: three across, each with its mark, and where a dragged one goes", pinned(cx), cx),
            section("Headed cards, dividers and callouts", cards(cx), cx),
            section("Rows to read, on the page itself: hairlines and no card; one that’s open has what it opened under it", ruled(cx), cx),
            section("Settings on the page itself: a quiet label, and its value beside it", values(), cx),
            section("Status rows with an action or a disclosure", status_rows(cx), cx),
            section("A listed notification", Notice::listed("n-listed", Tone::Info, "Codex 2.0.0 is available")
                .mark(kuvo_ui::icon::Mark::of_service("codex").unwrap())
                .detail("Studio")
                .at(Some("2m ago"))
                .trailing(Button::new("n-update", "Update").outlined().size(ButtonSize::Row)), cx),
            section("A listed notification that failed, its reason said whole", Notice::listed("n-listed-failed", Tone::Info, "Codex 2.0.0 is available")
                .mark(kuvo_ui::icon::Mark::of_service("codex").unwrap())
                .detail("Studio · The update could not be installed: another copy of it was still running. Quit it, then try again.")
                .wraps()
                .at(Some("2m ago"))
                .trailing(Button::new("n-again", "Try Again").outlined().size(ButtonSize::Row)), cx),
            section("A card that sums up what’s behind it, and a list opened in its place", summary(cx), cx),
            section("A notice in each tone: stopped, needs you, news, done", tones(cx), cx),
            section("What asks you something: every kind, folded, at work, answered", asks(cx), cx),
        ],
        cx,
    )
}

/// The one card for everything that asks: every part it can have, answered and folded.
fn asks(cx: &App) -> impl IntoElement {
    use kuvo_ui::{AskFact, AskFold, AskFrame, AskLead, AskOption, AskRow, AskText, FactIcon, AvatarFrame, ask::{LEAD, changed}, output::{DiffView, OutputWell, parse_patch}};
    let small = |id: &'static str, label: &'static str| Button::new(id, label).size(ButtonSize::Small);
    let fold = |id: &'static str| Button::icon_only(id, IconName::ChevronDown, "Fold").size(ButtonSize::Small);
    let face = |icon: IconName, size: Pixels| AvatarFrame::new(size).tile().child(Icon::new(icon).size(IconSize::Nav));
    let skill = |id: &'static str, line: &'static str| AskFrame::new(id, IconName::Library, "Release checklist").line(Some(line));
    let used = "Someone asks for a release.";
    let text = "1. Read the changelog from the last tag on.\n2. Run the tests on a clean checkout.";
    let column = || div().flex_1().min_w_0().flex().flex_col().gap(space::S4);
    let bot = |id: &'static str| AskFrame::new(id, AskLead::face(face(IconName::Bot, px(40.))), "Digest").line(Some("New bot"));
    let folded = |fold: AskFold| div().child(kuvo_ui::OnBox::new().child(fold)).child(div().relative().h(px(44.)).rounded(radius::CARD).border_1().border_color(cx.theme().colors.border_strong).bg(cx.theme().colors.surface));
    div()
        .flex()
        .items_start()
        .gap(space::S6)
        .child(column()
            .child(AskFrame::new("a-command", AskLead::agent("claude-code").expect("its mark"), "Run this command?").line(Some("Claude Code says: “It needs it to talk to Redis”")).waits(true).end(fold("a-command-fold")).lifted()
                .part(OutputWell::new("a-command-well", "npm install ioredis@5 --save"))
                .aside(small("a-command-else", "Something Else…").ghost())
                .action(small("a-command-no", "Don’t Allow").ghost()).action(small("a-command-always", "Always Allow npm install").outlined()).action(small("a-command-yes", "Allow Once").primary()))
            .child(AskFrame::new("a-question", IconName::Question, "Where should the rate limits live?").line(Some("Codex asks")).end(fold("a-question-fold")).lifted()
                .part(div().mx(-space::S1_5).flex().flex_col().gap(space::S0_5)
                    .child(AskOption::new("a-o-1", "In Redis").detail(Some("Shared by every server")).number(Some(1)))
                    .child(AskOption::new("a-o-2", "In memory").detail(Some("Each server counts on its own")).number(Some(2)).picked(true))
                    .child(AskOption::new("a-o-3", "Something Else…").number(Some(3)).quiet()))
                .said(None, "Press one to answer.")
                .action(small("a-question-skip", "Skip").ghost()))
            .child(AskFrame::new("a-unsent", IconName::Pencil, "Edit limits.ts?").line(Some("Claude Code asks")).waits(true).end(fold("a-unsent-fold")).lifted()
                .failed("Studio can’t be reached, so your answer didn’t go.", Some("connection refused (os error 61)"))
                .aside(small("a-unsent-else", "Something Else…").ghost())
                .action(small("a-unsent-no", "Don’t Allow").ghost()).action(small("a-unsent-yes", "Try Again").primary()))
            .child(AskFrame::new("a-away", IconName::Lock, "Let Scout use “Search API key”?").line(Some("Scout asks")).end(fold("a-away-fold")).lifted()
                .said(Some(Tone::Warning), "Studio hasn’t answered since 12:03. You can answer once it’s back.")
                .action(small("a-away-no", "Don’t Allow").ghost().disabled(true)).action(small("a-away-yes", "Allow Once").primary().disabled(true)))
            .child(AskFrame::new("a-several", IconName::Question, "Two things about the export").end(fold("a-several-fold")).lifted()
                .asked("Which formats?", div().mx(-space::S1_5).flex().flex_col().gap(space::S0_5)
                    .child(AskOption::new("a-m-1", "CSV").many(true).picked(true)).child(AskOption::new("a-m-2", "PDF").many(true)))
                .said(None, "1 of 2 answered")
                .action(small("a-several-skip", "Skip").ghost()).action(small("a-several-yes", "Answer").primary()))
            .child(folded(AskFold::new("a-fold", IconName::Terminal, "Run this command?").detail(Some("npm install ioredis@5")).waits(true).more(2))))
        .child(column()
            .child(bot("a-bot").end(fold("a-bot-fold")).lifted()
                .part(AskText::new("a-bot-job", "Read what was merged since the last summary, and sum it up in ten lines or fewer.\nWhat changed for customers comes first.\nThen fixes, then everything else in one line.\nSay so in one line when nothing changed.", 2, |_, _, _| {}))
                .text(div().flex().flex_col()
                    .child(AskFact::new(IconName::Clock, "Starts now, then every Monday at 09:00").changed(true))
                    .child(AskFact::new(FactIcon::agent("claude-code").expect("its mark"), "Uses your Claude account with Opus 5.6").end(small("a-bot-details", "Details").ghost())))
                .said(None, "To change something, say so below.")
                .action(small("a-bot-no", "Not Now").ghost()).action(small("a-bot-yes", "Create").primary()))
            .child(AskFrame::new("a-team", IconName::Bot, "Create these 2 bots?").line(Some("Both on this computer")).reason("Claude Code", Some("One bot for both would mix up its notes.")).lifted()
                .row(AskRow::new("a-row-1", face(IconName::Bot, LEAD), "Digest", "Sums up what changed").small("Every Monday at 09:00").picked(true, |_, _, _| {}).on_press(|_, _| {}))
                .row(AskRow::new("a-row-2", face(IconName::Bot, LEAD), "Review Buddy", "Reads new pull requests").small("Whenever one is opened").picked(false, |_, _, _| {}).on_press(|_, _| {}))
                .action(small("a-team-no", "Not Now").ghost()).action(small("a-team-yes", "Create 1 Bot").primary()))
            .child(AskFrame::new("a-part", IconName::Bot, "1 of 2 bots created").lifted()
                .row(AskRow::new("a-part-1", face(IconName::Bot, LEAD), "Digest", "Sums up what changed").came(Tone::Success).end(small("a-part-open", "Open Chat").outlined()))
                .row(AskRow::new("a-part-2", face(IconName::Bot, LEAD), "Review Buddy", "Reads new pull requests").came(Tone::Warning))
                .row(AskRow::new("a-part-3", AskLead::from(IconName::Library).alone(cx), "Release notes", "Writing release notes").came(Tone::Success).on_press(|_, _| {}))
                .said(Some(Tone::Warning), "Review Buddy couldn’t be made: studio-mini didn’t answer.")
                .action(small("a-part-no", "Not Now").ghost()).action(small("a-part-yes", "Try Again").primary()))
            .child(bot("a-working").lifted().part(changed("Every Monday at 09:00", cx)).working("Creating…"))
            .child(skill("p-change", "What changes")
                .band(DiffView::new("p-diff", std::rc::Rc::new(parse_patch("@@ -1,2 +1,2 @@\n 1. Read the changelog from the last tag on.\n-2. Run the tests.\n+2. Run the tests on a clean checkout.\n"))).flush().prose())
                .said(None, "Saves as your own copy. Updates by anthropics stop.")
                .action(small("p-change-no", "Not Now").ghost()).action(small("p-change-edit", "Edit Text").outlined()).action(small("p-change-yes", "Save").primary()))
            .child(skill("p-failed", "New skill").labelled("Used when", used)
                .failed("You already have a skill called Release checklist. Give this one another name.", None::<&str>)
                .action(small("p-failed-no", "Not Now").ghost()).action(small("p-failed-yes", "Add Skill").primary()))
            .child(skill("p-added", "New skill").labelled("Used when", used).text(text)
                .said(Some(Tone::Success), "Added. Every agent uses it from its next message.").action(small("p-open", "Open").outlined()))
            .child(skill("p-not", "Not added").end(small("p-again", "Show Again").ghost())))
}

/// Lines, entries, a question and a header, as a conversation's Activity puts them together.
fn summary(cx: &App) -> impl IntoElement {
    use kuvo_ui::summary::{SummaryEntry, SummaryHeader, SummaryLine, SummaryQuestion, Voice};
    let c = &cx.theme().colors;
    let mark = |service: &str| kuvo_ui::icon::Mark::of_service(service);
    let column = || div().w(px(316.)).p(space::S1).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.elevated).flex().flex_col();
    let stop = |id: &'static str| Button::new(id, "Stop").ghost().size(ButtonSize::Small);
    div().flex().items_start().gap(space::S4)
        .child(column()
            .child(SummaryLine::new("sum-sessions", "Sessions").lead(status_dot(c.warning)).words("1 waiting on you", Voice::Attention).words(", 1 failed", Voice::Failed).words(", 2 at work", Voice::Quiet).count(Some(64)).on_click(|_, _, _| {}))
            .child(SummaryEntry::new("sum-asks", "Move the blog to the new CMS").lead(mark("claude")).value(Some("4m"), Voice::Quiet).dot(Some(c.warning)).on_click(|_, _, _| {}))
            .child(SummaryEntry::new("sum-failed", "Port the limits view").lead(mark("codex")).value(Some("failed"), Voice::Failed).on_click(|_, _, _| {}))
            .child(SummaryEntry::new("sum-work", "Fix the sign-up form").lead(mark("claude")).value(Some("24m"), Voice::Quiet).action(Some(stop("sum-work-stop"))).pointed(true).on_click(|_, _, _| {}))
            .child(SummaryEntry::new("sum-ended", "Check rate limits").lead(mark("grok")).value(Some("ended"), Voice::Quiet).ended(true).on_click(|_, _, _| {}))
            .child(SummaryEntry::new("sum-away", "Audit onboarding spacing").lead(mark("codex")).value(Some("away"), Voice::Quiet).away(true).on_click(|_, _, _| {}))
            .child(SummaryLine::new("sum-commands", "Commands").words("3 running, longest 24m", Voice::Quiet).count(Some(3)).pointed(true).on_click(|_, _, _| {}))
            .child(SummaryLine::new("sum-files", "Files").words("a-long-name-that-is-cut-where-the-line-ends.md", Voice::Quiet).count(Some(41)).on_click(|_, _, _| {}))
            .child(SummaryLine::new("sum-wakes", "Wake-ups").words("reading…", Voice::Quiet)))
        .child(column()
            .child(SummaryHeader::new("sum-list", "Wake-ups", "Back to Activity", |_, _, _| {}))
            .child(SummaryEntry::new("sum-hourly", "Look over the open issues, answer what’s been waiting since yesterday and say what’s left").listed().detail(Some("Every hour")).value(Some("in 7m"), Voice::Quiet))
            .child(SummaryQuestion::new("sum-ask", "Cancel this wake-up?", "Check the deploy", "Cancel It"))
            .child(SummaryEntry::new("sum-waits", "Tell when the build breaks").listed().waits("Paused until you allow it").action(Some(Button::icon_only("sum-waits-stop", kuvo_ui::IconName::Close, "Stop this check").ghost().size(ButtonSize::Small))).offer(Some(Button::new("sum-waits-allow", "Allow…").size(ButtonSize::Small))))
            .child(SummaryQuestion::allows("sum-allow", "Let this check run every hour?", "Tell when the build breaks. This session asks before it runs commands.", "git fetch -q && gh run list -L1 --json conclusion"))
            .child(SummaryEntry::new("sum-command", "Follow the merge log").listed().typed_detail(Some("tail -f merge.log")).value(Some("24m"), Voice::Quiet)))
}

fn ruled(cx: &App) -> impl IntoElement {
    let row = |id: &'static str, title: &'static str, words: &'static str| {
        ListRow::new(id, title).description(words).description_lines(2).spacing(kuvo_ui::RowSpacing::Dense).end_slot(time("2h ago", cx)).on_click(|_, _, _| {})
    };
    div()
        .max_w(px(720.))
        .flex()
        .flex_col()
        .child(ListHeader::new("ruled-head", "Looked up when needed").count("3").ruled(false))
        .child(row("ruled-rest", "How the blog moves", "Posts move five at a time, oldest first, and each old address keeps working. 14 of 32 are over, and the pictures of the first ten still have to be made again for a wide window.").toggle(false).ruled(true))
        .child(row("ruled-hover", "Show it on a phone first", "Every picture of a change starts with the phone.").toggle(false).ruled(true).shown(RowState::Hovered))
        .child(ListRow::new("ruled-found", "Opening hours").description_found("Tuesday to Saturday, 10 to 18. In December also on Sundays.", 40..48).description_lines(2).spacing(kuvo_ui::RowSpacing::Dense).end_slot(time("3d ago", cx)).toggle(false).ruled(true).on_click(|_, _, _| {}))
        .child(row("ruled-open", "Spring is a secret until March 2", "No draft addresses, no picture names, no titles.").toggle(true).ruled(false))
        .child(div().pb(space::S5).border_b_1().border_color(cx.theme().colors.border).child(kuvo_ui::markdown::Markdown::new("ruled-text", "Nothing about the spring collection may be public before **March 2**.")))
}

fn values() -> impl IntoElement {
    let row = |id: &'static str, label: &'static str, value: &'static str| ListRow::new(id, label).value(div().truncate().child(value)).ruled(true);
    div()
        .max_w(px(720.))
        .flex()
        .flex_col()
        .child(row("value-text", "Computer", "studio-mini"))
        .child(row("value-opens", "Model", "Claude Opus 5.6").opens(|_, _, _| {}))
        .child(row("value-hover", "Personality", "Default tone").description("Uses the model’s default style.").opens(|_, _, _| {}).shown(RowState::Hovered))
        .child(ListRow::new("value-loading", "Works in").value(kuvo_ui::small::LoadingLabel::new("value-busy", "Loading…").compact()).ruled(true))
        .child(ListRow::new("value-danger", "Delete Mira…").danger(true).ruled(false).tab_stop().on_click(|_, _, _| {}))
}

fn status_rows(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    div().flex().flex_col().max_w(px(720.))
        // (Whose they all are, once at the heading; a chip of someone's own words gives way in a narrow window.)
        .child(ListHeader::new("marked", "Claude Code").mark(kuvo_ui::icon::Mark::of_service("claude")))
        .children([720., 340.].map(|width| div().w(px(width)).pb(space::S3).child(ListRow::new(("marked-row", width as usize), "sam@studio.example")
            .title_extra_shrinks(kuvo_ui::small::Chip::new(("marked-chip", width as usize), "Shared with the whole team until March").small().pill().quiet().shrinks())
            .end_slot(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("This Mac, lab"))
            .in_card(true, true))))
        .child(ListHeader::new("permissions", "Permissions"))
        .child(ListRow::new("screen", "Agents can’t look at the screen")
            .wrap_title()
            .description("Turn on Kuvo Helper under Screen Recording.")
            .status_mark(kuvo_ui::Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning))
            .end_slot(Button::new("open-settings", "Open System Settings").outlined().size(ButtonSize::Row))
            .in_card(true, true))
        .child(div().h(space::S6))
        // (The same row wide, and in a narrow window: its end goes under its words.)
        .children([720., 340.].map(|width| div().w(px(width)).pb(space::S3).child(ListRow::new(("branch", width as usize), "Branch prefix")
            .wrap_title()
            .description("How a session’s own branch in a worktree starts.")
            .end_under_when_narrow()
            .end_slot(div().w(px(260.)).child(Button::new(("branch-value", width as usize), "Choose…").outlined().size(ButtonSize::Row)))
            .in_card(true, true))))
        .child(ListRow::new("current", "Kuvo is up to date")
            .status_mark(kuvo_ui::Icon::new(IconName::Check).size(IconSize::Nav).color(c.success))
            .in_card(true, false))
        .child(ListRow::new("details", "Details")
            .description("macOS 27.0.1")
            .toggle(false)
            .on_click(|_, _, _| {})
            .in_card(false, true))
}

fn time(text: &'static str, cx: &App) -> impl IntoElement {
    div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(text)
}

fn sidebar(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let more = || Button::icon_only("more", IconName::More, "More").size(ButtonSize::Small);
    div()
        .flex()
        .flex_col()
        .w(px(260.))
        .flex_none()
        .p(space::S2)
        .gap(space::S0_5)
        .rounded(radius::CARD)
        .bg(c.background)
        .border_1()
        .border_color(c.border)
        .child(NavRow::new("r-new", "New session").icon(IconName::Compose))
        .child(NavRow::new("r-search", "Search").icon(IconName::Search).trailing(time("⌘K", cx)))
        .child(NavRow::new("r-bots", "Bots").icon(IconName::Bot).trailing(count_badge(3, cx)))
        .child(div().flex().px(space::S2).child(kuvo_ui::row::bot_lines(
            "Mira".into(), Some(("example-computer".into(), "Studio")),
            time("The backup finished.", cx).into_any_element(),
            Some(status_dot(c.success).halo().into_any_element()), false, cx,
        )))
        .child(NavRow::new("r-machines", "Machines").icon(IconName::Computer).shown(RowState::Hovered))
        .child(NavRow::new("r-usage", "Usage").icon(IconName::Clock).disabled(true).trailing(time("Soon", cx)))
        // (A section with its count beside its label: "Needs You". What waits on you is amber.)
        .child(SectionHeader::new("needs-you", "Needs You").count("2"))
        .child(NavRow::new("r-ask", "Pick a date for the launch").leading(status_dot(c.warning)).trailing(time("3m", cx)))
        .child(
            SectionHeader::new("projects", "Projects")
                .action(Button::icon_only("p-add", IconName::Plus, "New project").size(ButtonSize::Small))
                .action(more()),
        )
        .child(
            NavRow::new("r-web", "Web")
                .leading(Avatar::new("Web").size(px(18.)))
                .trailing(count_badge(1, cx))
                .selected(true),
        )
        .child(
            NavRow::new("r-fix", "Fix sign-up form data persistence on taken emails")
                .indent(1)
                .leading(status_dot(c.success).halo()),
        )
        .child(
            NavRow::new("r-test", "Add a duplicate-email test")
                .indent(1)
                .leading(status_dot(c.success))
                .trailing(time("2m", cx)),
        )
        .child(
            NavRow::new("r-forms", "Check the other forms")
                .indent(1)
                .leading(status_dot(c.warning))
                .trailing(time("5m", cx))
                .hover_trailing(more()),
        )
        // (What folds under a row: its arrow, in the mark's place, under the pointer and unfolded.)
        .child(NavRow::new("r-folded", "Rate limits per API key").shown(RowState::Hovered).trailing(time("20m", cx))
            .fold(false, "Show 3 sub-sessions", "Show 3 sub-sessions", |_, _, _| {}))
        .child(NavRow::new("r-unfolded", "Move the blog to the new CMS").trailing(time("1h", cx))
            .fold(true, "Hide 1 sub-session", "Hide 1 sub-session", |_, _, _| {}))
        .child(NavRow::new("r-api", "API").leading(Avatar::new("API").size(px(18.))).trailing(time("1h", cx)))
        .child(NavRow::new("r-infra", "Infra").leading(Avatar::new("Infra").size(px(18.))).muted(true).trailing(time("2w", cx)))
        // A side panel's group, with how many are in it.
        .child(SectionHeader::new("done", "Done").count("2"))
        .child(NavRow::new("r-done", "Read the error codes").icon(IconName::Bot).trailing(time("3d", cx)))
}

/// Faces pinned on top of the sidebar, a row under them, one that stands there alone, and the same in the narrow sidebar.
fn pinned(cx: &mut Context<Gallery>) -> gpui::Div {
    use kuvo_ui::row::{NARROW_FACE, PinnedFace, PinnedFaces, bot_lines, bot_row, narrow_face, pin_place};
    let c = cx.theme().colors.clone();
    let face = |size| kuvo_ui::AvatarFrame::blank(size).into_any_element();
    let focus: Vec<_> = (0..8).map(|_| cx.focus_handle()).collect();
    // (As wide as the rows are in the frames under it.)
    let faces = PinnedFaces::new(px(280.) - space::S2 * 2. - px(2.));
    let size = faces.face();
    let cell = |at: usize, name: &str, mark: Option<gpui::Hsla>, beside: Option<&str>, selected: bool, quiet: bool| PinnedFace {
        selector: format!("pinned-{name}-{at}-{selected}"),
        face: face(size),
        size,
        mark: mark.map(|color| status_dot(color).into_any_element()),
        name: name.into(),
        beside: beside.map(str::to_owned),
        selected,
        quiet,
        progress: (at == 3).then_some(0.4),
        said: name.into(),
    }.draw(&focus[at], cx);
    let line = div().truncate().text_role(kuvo_ui::TextRole::RowDetail).text_color(c.text_muted).child("The nightly build passed.").into_any_element();
    div()
        .flex()
        .gap(space::S6)
        .child(
            div().w(px(280.)).flex_none().p(space::S2).rounded(radius::CARD).bg(c.sidebar).border_1().border_color(c.border)
                .child(faces.draw().children([
                    cell(0, "Chief", Some(c.success), None, false, false).into_any_element(),
                    cell(1, "Mira", Some(c.warning), Some("Studio"), true, false).into_any_element(),
                    cell(2, "Mira", None, Some("lab"), false, true).into_any_element(),
                    cell(3, "Release notes and changelog", Some(c.accent), None, false, false).into_any_element(),
                    pin_place("Drop to pin", size, cx).into_any_element(),
                ].into_iter().enumerate().map(|(at, face)| faces.place(face, at, false, None))))
                .child(bot_row("gallery-bot-row".into(), face(px(40.)), bot_lines("Wren".into(), Some(("gallery-bot-computer".into(), "lab")), line, None, false, cx), false, &focus[4], "Wren, lab".into(), cx)),
        )
        .child(
            div().w(px(280.)).flex_none().p(space::S2).rounded(radius::CARD).bg(c.sidebar).border_1().border_color(c.border)
                .child(faces.draw().child(faces.place(cell(7, "Chief", Some(c.success), None, false, false).into_any_element(), 0, true, None))),
        )
        .child(
            div().w(px(64.)).flex_none().py(space::S2).flex().flex_col().items_center().gap(space::S0_5).rounded(radius::CARD).bg(c.sidebar).border_1().border_color(c.border)
                .child(narrow_face("gallery-narrow-1".into(), face(NARROW_FACE), Some(status_dot(c.success).into_any_element()), false, &focus[5], "Chief".into(), cx))
                .child(narrow_face("gallery-narrow-2".into(), face(NARROW_FACE), None, true, &focus[6], "Mira".into(), cx)),
        )
}

fn accounts(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let connect = |id: &'static str| Button::new(id, "Connect").size(ButtonSize::Small);
    let value = |text: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(space::S1)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(text)
            .child(kuvo_ui::Icon::new(IconName::ChevronRight).color(c.text_faint))
    };
    div().flex().flex_col().flex_1().gap(space::S2).child(row_card(
        [
            ListRow::new("a-claude", "Claude Code")
                .start_slot(kuvo_ui::Icon::new(IconName::Sparkle))
                .title_extra(Chip::new("det-1", "Detected").dot().tone(ChipTone::Success))
                .description("Max plan, signed in on this Mac")
                .end_slot(connect("a-c1"))
                .into_any_element(),
            ListRow::new("a-codex", "Codex")
                .start_slot(kuvo_ui::Icon::new(IconName::Terminal))
                .description("Signed in on this Mac")
                .end_slot(Chip::new("conn", "Connected").tone(ChipTone::Success))
                .shown(RowState::Hovered)
                .into_any_element(),
            ListRow::new("a-copilot", "GitHub Copilot")
                .start_slot(kuvo_ui::Icon::new(IconName::Branch))
                .description("Copilot Pro or Business")
                .end_slot(connect("a-c3"))
                .into_any_element(),
            // Something taller it leads: its icon and its end stay beside its title.
            ListRow::new("a-leads", "GitHub Copilot")
                .start_slot(kuvo_ui::Icon::new(IconName::Branch))
                .end_slot(Button::new("a-leads-cancel", "Cancel").size(ButtonSize::Small).ghost())
                .leads(
                    kuvo_ui::option_list(cx)
                        .child(kuvo_ui::OptionCard::row("a-leads-public", "GitHub.com", false).first(true).compact().description("Public").selected(true).on_click(|_, _, _| {}))
                        .child(kuvo_ui::OptionCard::row("a-leads-own", "GitHub Enterprise", true).compact().description("Data residency or self-hosted").on_click(|_, _, _| {})),
                    kuvo_ui::IconSize::Medium.pixels(),
                )
                .into_any_element(),
            ListRow::new("a-sleep", "Keep working when this Mac sleeps")
                .start_slot(kuvo_ui::Icon::new(IconName::Computer))
                .description("A session can move to another of your computers")
                .end_slot(value("On"))
                .on_click(|_, _, _| {})
                .into_any_element(),
            // A choice whose words matter among other rows, what someone typed, and what adds one more.
            ListRow::option("a-option-ask", "Ask First", true).description("Asks before it changes files or runs commands.").on_click(|_, _, _| {}).into_any_element(),
            ListRow::option("a-option-full", "Full Access", false).description("Never asks.").on_click(|_, _, _| {}).into_any_element(),
            ListRow::new("a-typed", "git push").mono_title().description("When an agent runs it").end_slot(value("Always ask")).into_any_element(),
            ListRow::add("a-add", "Add a Command, File or Website…").on_click(|_, _, _| {}).into_any_element(),
            ListRow::new("a-delete", "Delete Bot…")
                .start_slot(kuvo_ui::Icon::new(IconName::Trash).color(c.danger))
                .description("Reached with Tab, as a row that's pressed whole can be")
                .danger(true)
                .tab_stop()
                .opens(|_, _, _| {})
                .into_any_element(),
        ],
        cx,
    ))
}

/// A card's forms (headed, dense, flush with rows), the divider's, and a notice standing on its own.
fn cards(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let words = |text: &'static str| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(text);
    let left = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            Card::new()
                .header(ListHeader::new("c-head", "Adding a computer").count("2 steps").end_slot(Button::new("c-add", "Add").size(ButtonSize::Small)))
                .child(div().text_ui(TypeSize::Body).text_color(c.text).child("SSH host"))
                .child(words("A part of the card, under a hairline inset as a row's is."))
                .child(div().flex().justify_end().gap(space::S3).child(Button::new("c-dismiss", "Dismiss").size(ButtonSize::Small)).child(Button::new("c-again", "Try Again").size(ButtonSize::Small).primary())),
        )
        .child(
            Card::new()
                .header(ListHeader::new("c-dense", "Dense").meta("Parts with a dense list's room."))
                .dense()
                .child(words("One"))
                .child(words("Two")),
        )
        .child(
            Card::new()
                .header(ListHeader::new("c-flush", "Flush").meta("Parts that bring their own room: a log, a picture, a list."))
                .flush_with_inset(space::S4)
                .child(div().p(space::S4).bg(c.sunken).text_mono(TypeSize::Small).text_color(c.text_muted).child("15:02:11 started"))
                .child(div().p(space::S4).bg(c.sunken).text_mono(TypeSize::Small).text_color(c.text_muted).child("15:02:14 gave up")),
        )
        .child(
            Card::new()
                .header(ListHeader::new("c-featured", "Featured").meta("The one to look at first among cards side by side."))
                .featured(true)
                .child(div().text_ui(TypeSize::Body).text_color(c.text).child("Pro"))
                .child(words("Recommended for daily work.")),
        )
        .child(
            Card::new()
                .header(ListHeader::new("c-raised", "Raised").meta("A plain card on the lighter surface, without a border or glow."))
                .raised()
                .child(div().text_ui(TypeSize::Body).text_color(c.text).child("A computer from Kuvo"))
                .child(words("Stands out gently beside a plain card.")),
        )
        .child(
            // Two cards side by side, one with more in it: `fills` ends both on one line, and
            // each one's band says what holds for it alone (solid on the featured one).
            div()
                .grid()
                .grid_cols(2)
                .gap(space::S3)
                .child(div().flex().flex_col().child(Card::new().fills().band("New", None).child(div().text_display(kuvo_ui::Display::Price).text_color(c.text).child("$19")).child(words("Fills: as tall as its neighbour."))))
                .child(
                    div().flex().flex_col().child(
                        Card::new()
                            .fills()
                            .featured(true)
                            .band("New", Some("Recommended".into()))
                            .child(div().text_display(kuvo_ui::Display::Price).text_color(c.text).child("$49"))
                            .child(words("Band: what holds for this card alone, solid when featured."))
                            .child(div().flex().flex_col().gap(space::S2).child(point("Points an offer makes", true, cx)).child(point("A check before each", true, cx))),
                    ),
                ),
        );
    let right = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(space::S4)
        .child(Notice::inline("n-callout", Tone::Error, "Couldn’t start the bot").detail("Its folder was moved.").callout())
        .child(Notice::inline("n-callout-warn", Tone::Warning, "This computer is away").detail("Its sessions wait for it.").action("Retry", |_, _, _| {}).callout())
        .child(Notice::inline("n-callout-info", Tone::Info, "An update is ready").callout())
        .child(
            Notice::inline("n-callout-below", Tone::Warning, "Uncommitted work in 2 worktrees")
                .below(words("kuvo-ai · 3 files changed"))
                .below(words("kuvo-web · 1 file changed"))
                .below(div().flex().gap(space::S2).child(Button::new("n-below-open", "Open Folder").size(ButtonSize::Small)))
                .callout(),
        )
        .child(words("Divider"))
        .child(Divider::horizontal())
        .child(words("Inset, as a sidebar's rows are"))
        .child(Divider::horizontal().inset())
        .child(words("Strong, on a raised surface"))
        .child(Divider::horizontal().strong())
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(words("Upright"))
                .child(Divider::vertical())
                .child(words("between things"))
                .child(Divider::vertical().inset())
                .child(words("in a bar")),
        )
        .child(words("Full: as tall as the figures it stands between"))
        .child(
            div()
                .flex()
                .items_stretch()
                .gap(space::S4)
                .child(div().flex().flex_col().child(words("Cost")).child(div().text_ui(TypeSize::Title).text_color(c.text).child("$12")))
                .child(Divider::vertical().full())
                .child(div().flex().flex_col().child(words("Tokens")).child(div().text_ui(TypeSize::Title).text_color(c.text).child("1.2M"))),
        )
        .child(words("A list's rows, not in a card: inset, their wash past their words"))
        .child(
            div()
                .flex()
                .flex_col()
                .child(ListRow::new("l-hover", "Linear").description("Issues and projects").inset().on_click(|_, _, _| {}).shown(RowState::Hovered))
                .child(Divider::horizontal())
                .child(ListRow::new("l-selected", "Mac Studio").description("The one it was opened for").inset().selected(true))
                .child(Divider::horizontal())
                .child(ListRow::new("l-muted", "Old laptop").description("Can't be picked now").inset().muted(true)),
        );
    div().flex().gap(space::S8).items_start().child(left).child(right)
}

fn body(cx: &App) -> impl IntoElement {
    div().flex().gap(space::S8).items_start().child(sidebar(cx)).child(accounts(cx))
}

fn tones(_cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(space::S2)
        .child(Notice::said("t-error", Tone::Error, "Couldn’t send it: the computer is offline."))
        .child(Notice::inline("t-warning", Tone::Warning, "Studio asks first for now").detail("Full Access is held until it’s updated."))
        .child(Notice::inline("t-info", Tone::Info, "An update is ready"))
        .child(Notice::inline("t-success", Tone::Success, "You’re on the list. We’ll email you."))
}
