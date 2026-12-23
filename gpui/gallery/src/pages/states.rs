use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, StyledImage as _, Window, div};
use kuvo_ui::{
    ActiveTheme, AnswerKind, AnswerLine, Button, ButtonSize, CouldntLoad, Empty, IconName, ListHeader, ListRow, LoadingLabel, LoadingRows, LoadingText, PageLine, RowShape, StyledType, TypeSize,
    theme::space,
};

use crate::{Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    frame(
        "Loading, couldn’t load, nothing there",
        "What a list or a page says while its data is on its way, when it couldn’t be read, and when there’s nothing in it. Never a blank or a 0 for what isn’t known yet.",
        vec![
            section("Loading: a region, a text, and one row", loading(cx), cx),
            section("A list: being read, read, couldn’t be read, trying again. Nothing moves between them", list_places(cx), cx),
            section("Under a page’s title: what it’s for, or what’s late, in one place", page_lines(cx), cx),
            section("What came of a press: one held line, under a field or on its own", answers(cx), cx),
            section("Couldn’t load: beside the words, in a card, after a failed try, while it runs", failed_rows(cx), cx),
            section("Couldn’t load: data from before, under a page title and on one part of a page", stale(cx), cx),
            section("Couldn’t load: a list with nothing read, and a whole view", failed_whole(cx), cx),
            section("Nothing there: a row, a card’s row, a dashed box, a whole view", empty(cx), cx),
            section("Quiet, filling a side panel or a new conversation; dense, in the sidebar", quiet(cx), cx),
            section("A line on a page, under what it’s about", lines(cx), cx),
            section("In a picture’s or a file’s place", tiles(cx), cx),
            section("Over a picture in the viewer, dark in every theme", viewer(cx), cx),
            section("A whole view while it works, one that waited too long, and one with why the last try failed", whole_states(cx), cx),
            section("A file shown in a conversation: ready, being checked, gone from the disk, couldn’t be read", files(cx), cx),
        ],
        cx,
    )
}

fn label(words: &'static str, cx: &App) -> impl IntoElement {
    div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(words)
}

fn column(cx: &App, items: impl IntoIterator<Item = (&'static str, AnyElement)>) -> impl IntoElement {
    div().flex().flex_col().gap(space::S6).children(items.into_iter().map(|(words, piece)| div().flex().flex_col().gap(space::S2).child(label(words, cx)).child(piece)))
}

fn row(id: &'static str, title: &'static str, first: bool) -> AnyElement {
    ListRow::new(id, title).description("Opus 5.5 · 2 hours ago").in_card(first, false).into_any_element()
}

fn loading(cx: &App) -> impl IntoElement {
    column(
        cx,
        [
            ("A region being read (appears after 200 ms, pulsing)", LoadingLabel::new("g-loading", "Loading sessions…").into_any_element()),
            ("A text being read: its lines’ shapes, still", LoadingText::new("g-loading-text", "Loading the note").into_any_element()),
            ("One line of a list of its own (a turn's earlier steps)", LoadingLabel::new("g-loading-flush", "Loading earlier steps…").flush().into_any_element()),
            ("One row of a list", div().flex().flex_col().child(row("g-loading-row-1", "Fix sign-up form", true)).child(ListRow::new("g-loading-row-2", "").body(LoadingLabel::new("g-loading-compact", "Loading more…").compact()).in_card(false, true)).into_any_element()),
        ],
    )
}

/// One list's place, in each state it can be in.
fn list_places(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    let shape = RowShape::new(gpui::px(32.)).end(gpui::px(30.));
    let tile = || div().size(gpui::px(32.)).rounded(kuvo_ui::theme::radius::NAV).bg(cx.theme().colors.sunken);
    let failed = |id: &'static str| CouldntLoad::new(id, "Couldn’t load your skills.").then("studio-mini didn’t answer.").on_retry(noop);
    column(
        cx,
        [
            ("Being read (its rows’ shapes, after 200 ms, still; as many as last time)", LoadingRows::new("g-rows-loading", "Loading skills", shape).count(3).into_any_element()),
            ("Read, but a size in it still being measured", ListRow::new("g-rows-measuring", "14 worktrees still in use").end_slot(kuvo_ui::LoadingWords::new("g-measuring", "Measuring")).into_any_element()),
            (
                "Read",
                div()
                    .flex()
                    .flex_col()
                    .children([("g-rows-1", "Release notes", "Writes them from what changed since the last one."), ("g-rows-2", "Code review", "Reads a change and says what could break."), ("g-rows-3", "Meeting notes", "Turns a recording into decisions and tasks.")].map(|(id, title, words)| {
                        ListRow::new(id, title).description(words).start_slot(tile()).end_slot(kuvo_ui::small::Switch::new(gpui::SharedString::from(format!("{id}-on")), true))
                    }))
                    .into_any_element(),
            ),
            ("Couldn’t be read: one row like them", failed("g-rows-failed").like_rows(shape).into_any_element()),
            ("Trying again: the button turns in its place", failed("g-rows-again").retrying(true).like_rows(shape).into_any_element()),
            ("It tries again by itself: nothing to press", CouldntLoad::new("g-rows-itself", "Couldn’t load your skills.").then("studio-mini is offline. They load when it’s back.").like_rows(shape).into_any_element()),
        ],
    )
}

fn page_lines(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    let page = |line: PageLine| {
        div().flex().flex_col().child(div().text_ui(TypeSize::Title).medium().child("Skills")).child(line).into_any_element()
    };
    let line = |id: &'static str| PageLine::new(id, "What your agents know how to do, on every computer.");
    let late = Some("studio-mini is offline. What’s here is from 10:42.");
    column(
        cx,
        [
            ("What the page is for", page(line("g-line-rest"))),
            ("Something’s late, and it goes on by itself", page(line("g-line-late").late(late))),
            ("Trying now could help", page(line("g-line-retry").late(late).on_retry("Try Again", false, noop))),
            ("Trying again", page(line("g-line-trying").late(late).on_retry("Try Again", true, noop))),
        ],
    )
}

fn answers(cx: &App) -> impl IntoElement {
    let line = |piece: AnswerLine| div().w(gpui::px(420.)).child(piece).into_any_element();
    column(
        cx,
        [
            ("At rest", line(AnswerLine::new("g-answer-hint", AnswerKind::Hint, "A GitHub link, a repository’s name or an npx line."))),
            ("Longer than 5 seconds (the button turns)", line(AnswerLine::new("g-answer-busy", AnswerKind::Busy, "Still reading from GitHub…"))),
            ("It goes on by itself", line(AnswerLine::new("g-answer-waiting", AnswerKind::Waiting, "GitHub takes no more requests until 14:32. It goes on by itself."))),
            ("Pressing again may help", line(AnswerLine::new("g-answer-failed", AnswerKind::Failed, "Couldn’t reach GitHub. Check the connection."))),
            ("What was typed has to change", line(AnswerLine::new("g-answer-wrong", AnswerKind::Wrong, "There’s no SKILL.md at this link."))),
        ],
    )
}

fn failed_rows(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    column(
        cx,
        [
            ("A row, with Try Again", CouldntLoad::new("g-failed-row", "Couldn’t load the Library.").then("The connection dropped while it was read.").icon(IconName::Warning).on_retry(noop).into_any_element()),
            (
                "A card’s last row",
                div().flex().flex_col().child(row("g-failed-card-1", "Fix sign-up form", true)).child(CouldntLoad::new("g-failed-card", "Couldn’t load older sessions.").on_retry(noop).in_card(false, true)).into_any_element(),
            ),
            ("Try Again failed again", CouldntLoad::new("g-failed-tried", "Couldn’t load the Library.").on_retry(noop).tried(Some("Tried just now")).into_any_element()),
            ("Try Again under way", CouldntLoad::new("g-failed-busy", "Couldn’t load the Library.").on_retry(noop).retrying(true).into_any_element()),
            ("Nothing to press: it tries again by itself", CouldntLoad::new("g-failed-quiet", "Couldn’t load the Library. Trying again in a moment.").into_any_element()),
        ],
    )
}

fn stale(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    column(
        cx,
        [
            ("Under a page’s title", CouldntLoad::new("g-stale-bar", "studio-mini is offline · data from 10:42").on_retry(noop).bar().into_any_element()),
            ("Under a page’s title, while it runs", CouldntLoad::new("g-stale-bar-busy", "studio-mini is offline · data from 10:42").on_retry(noop).retrying(true).retrying_words("Refreshing…").bar().into_any_element()),
            ("Under a page’s title, after a failed try", CouldntLoad::new("g-stale-bar-tried", "studio-mini is offline · data from 10:42").on_retry(noop).tried(Some("Tried just now")).bar().into_any_element()),
            ("On one computer’s part of a page", CouldntLoad::new("g-stale-note", "Offline · data from 10:42").note().into_any_element()),
        ],
    )
}

fn failed_whole(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    column(
        cx,
        [
            ("A list with nothing read", CouldntLoad::new("g-failed-boxed", "Couldn’t load your skills.").then("Check that studio-mini is on and connected.").on_retry(noop).boxed().into_any_element()),
            (
                "Filling a view",
                CouldntLoad::new("g-failed-whole", "Can’t Reach studio-mini")
                    .icon(IconName::Computer)
                    .then("Make sure it’s on and connected, then Try Again.")
                    .on_retry(noop)
                    .tried(Some("Tried just now"))
                    .whole()
                    .into_any_element(),
            ),
            ("Filling a view, while it runs", CouldntLoad::new("g-failed-whole-busy", "Can’t Reach studio-mini").icon(IconName::Computer).then("Make sure it’s on and connected, then Try Again.").on_retry(noop).retrying(true).whole().into_any_element()),
        ],
    )
}

fn empty(cx: &App) -> impl IntoElement {
    let add = || Button::new("g-empty-add", "Add Skill").size(ButtonSize::Small);
    column(
        cx,
        [
            ("A row", Empty::new("g-empty-row", "No settings match “proxy”.").then("Try fewer words, or other ones.").into_any_element()),
            (
                "A card’s only row, under its header",
                div().flex().flex_col().child(ListHeader::new("g-empty-header", "Saved sign-ins")).child(Empty::new("g-empty-card", "No sign-ins saved yet.").then("Kuvo saves one when an agent signs in.").in_card(true, true)).into_any_element(),
            ),
            ("A list with nothing in it", Empty::new("g-empty-boxed", "No skills yet.").then("Skills teach your agents how to do one thing well.").action(add()).boxed().into_any_element()),
            (
                "One of a page’s views, where its rows would start",
                Empty::new("g-empty-page", "Nothing yet")
                    .then("Mira writes down here what it should still know next time. You can change or remove any of it.")
                    .action(Button::new("g-empty-page-tell", "Tell It Something").size(ButtonSize::Small))
                    .page()
                    .into_any_element(),
            ),
            ("Filling a view", Empty::new("g-empty-whole", "No Bots Yet").icon(IconName::Bot).then("A bot leads work and hands it to sessions.").action(Button::new("g-empty-new-bot", "New Bot").size(ButtonSize::Small).primary()).whole().into_any_element()),
        ],
    )
}

fn quiet(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    let room = |piece: AnyElement| div().h(gpui::px(200.)).flex().flex_col().child(piece).into_any_element();
    column(
        cx,
        [
            ("Loading, filling its room", room(LoadingLabel::new("g-loading-fill", "Reading changes…").fill().into_any_element())),
            ("Nothing there, quietly", room(Empty::new("g-quiet-empty", "No Changes").then("Everything in this folder is committed.").quiet().into_any_element())),
            ("Couldn’t load, quietly", room(CouldntLoad::new("g-quiet-failed", "Couldn’t Read the Branches").then("git exited with status 128.").on_retry(noop).quiet().into_any_element())),
            (
                "Dense: one line in the sidebar",
                div()
                    .w(gpui::px(260.))
                    .flex()
                    .flex_col()
                    .child(LoadingLabel::new("g-dense-loading", "Loading sessions…").dense())
                    .child(Empty::new("g-dense-empty", "No sessions yet.").dense())
                    .child(CouldntLoad::new("g-dense-failed", "Bots couldn’t be read.").then("studio-mini didn’t answer.").dense())
                    .child(CouldntLoad::new("g-dense-retry", "Couldn’t search").on_retry(noop).dense())
                    .into_any_element(),
            ),
        ],
    )
}

fn lines(cx: &App) -> impl IntoElement {
    column(
        cx,
        [
            ("Nothing there", Empty::new("g-line-empty", "It hasn’t started a session yet.").line().into_any_element()),
            ("Couldn’t load", CouldntLoad::new("g-line-failed", "Couldn’t load this bot’s sessions.").line().on_retry(|_, _, _| {}).into_any_element()),
        ],
    )
}

fn tiles(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    let tile = |piece: AnyElement| div().w(gpui::px(240.)).h(gpui::px(140.)).child(piece).into_any_element();
    div()
        .flex()
        .gap(space::S4)
        .child(div().flex().flex_col().gap(space::S2).child(label("Being read", cx)).child(tile(LoadingLabel::new("g-tile-loading", "screenshot.png").tile().into_any_element())))
        .child(div().flex().flex_col().gap(space::S2).child(label("A picture", cx)).child(tile(kuvo_ui::picture(kuvo_ui::icon::kuvo_mark(cx.theme().appearance), cx).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element())))
        .child(div().flex().flex_col().gap(space::S2).child(label("A picture decoded again", cx)).child(tile(kuvo_ui::picture::decoding(cx))))
        .child(div().flex().flex_col().gap(space::S2).child(label("Not there any more", cx)).child(tile(Empty::new("g-tile-missing", "screenshot.png\nIt isn’t there any more.").icon(IconName::Image).tile().into_any_element())))
        .child(div().flex().flex_col().gap(space::S2).child(label("Couldn’t load, with Try Again", cx)).child(tile(CouldntLoad::new("g-tile-failed", "screenshot.png\nCouldn’t load this image.").icon(IconName::Image).on_retry(noop).tile().into_any_element())))
}

fn viewer(cx: &App) -> impl IntoElement {
    let noop = |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {};
    let v = &cx.theme().colors.viewer;
    let stage = |piece: AnyElement| div().w(gpui::px(260.)).h(gpui::px(180.)).rounded(kuvo_ui::theme::radius::CARD).bg(v.scrim).flex().items_center().justify_center().child(piece).into_any_element();
    div()
        .flex()
        .gap(space::S4)
        .child(div().flex().flex_col().gap(space::S2).child(label("Being read", cx)).child(stage(LoadingLabel::new("g-viewer-loading", "Loading image…").viewer().into_any_element())))
        .child(div().flex().flex_col().gap(space::S2).child(label("Not there any more", cx)).child(stage(Empty::new("g-viewer-missing", "That file isn’t there any more.").icon(IconName::Image).viewer().into_any_element())))
        .child(div().flex().flex_col().gap(space::S2).child(label("Couldn’t load, with Try Again", cx)).child(stage(CouldntLoad::new("g-viewer-failed", "Couldn’t load this image.").icon(IconName::Image).on_retry(noop).viewer().into_any_element())))
}

fn whole_states(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let framed = |piece: AnyElement| div().flex_1().min_w_0().rounded(kuvo_ui::theme::radius::CARD).border_1().border_color(c.border).child(piece).into_any_element();
    div()
        .flex()
        .gap(space::S4)
        .child(framed(Empty::new("g-whole-busy", "Updating Studio").then("It restarts by itself. This takes a minute or two.").icon(IconName::Info).busy(true).action(Button::new("g-whole-busy-go", "Update Now").primary()).whole().into_any_element()))
        .child(framed(Empty::new("g-whole-warning", "Studio Is Older Than This App").then("Update it to use it from here.").icon(IconName::Warning).warning(true).action(Button::new("g-whole-switch", "Switch to Mini")).action(Button::new("g-whole-go", "Update Now").primary()).whole().into_any_element()))
        .child(framed(
            Empty::new("g-whole-note", "Can’t Reach Studio")
                .then("Make sure it’s on and connected, then Try Again.")
                .icon(IconName::Info)
                .note(kuvo_ui::Notice::said("g-whole-note-error", kuvo_ui::Tone::Warning, "Couldn’t reach it: the connection timed out."))
                .action(Button::new("g-whole-again", "Try Again").primary())
                .whole()
                .into_any_element(),
        ))
}

fn files(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let w = gpui::px(380.);
    div()
        .flex()
        .flex_col()
        .gap(space::S3)
        .child(kuvo_ui::FileCard::new("g-file-ready", "report.pdf").tag("PDF", c.danger).line("PDF · 1.2 MB").max_w(w).action(Button::new("g-file-open", "Open").icon_after(IconName::External).size(ButtonSize::Small)))
        .child(kuvo_ui::FileCard::new("g-file-text", "notes.md").tag("MD", c.accent).line("Markdown · 4.1 KB").max_w(w).action(Button::new("g-file-preview", "Preview").icon_after(IconName::PanelRight).size(ButtonSize::Small)).action(Button::icon_only("g-file-open-2", IconName::External, "Open").style(kuvo_ui::ButtonStyle::Secondary).size(ButtonSize::Small)))
        .child(kuvo_ui::FileCard::new("g-file-checking", "data.json").tag("JSON", c.text_muted).checking("JSON · Checking…").max_w(w))
        .child(kuvo_ui::FileCard::new("g-file-missing", "draft.txt").icon(IconName::File).missing("No longer on disk · tmp/").max_w(w))
        .child(kuvo_ui::FileCard::new("g-file-failed", "photo.png").icon(IconName::Image).failed("The computer is offline.").max_w(w).action(Button::new("g-file-again", "Try Again").size(ButtonSize::Small)))
}
