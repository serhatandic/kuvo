use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Button, JobCard, PlanChip, PlanTile, QuestionCard, Standing, StyledType, TypeSize, WorkCard,
    button::ShownState,
    icon::Mark,
    plan_tile::TILE,
    theme::space,
    stage::Time,
    work_card::{self, ChangedFile, CodeLine, Try},
};

use crate::{Gallery, page as frame, section};

pub fn page(_window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    let question = question(cx).into_any_element();
    frame(
        "Work and plans",
        "What the app's first minutes are made of: pieces of work one can see into, and the plans someone may pay for. A card's frame is whoever draws it's, so one can turn into another.",
        vec![
            section("Work: an example's, at one and a half and at its usual size", example(cx), cx),
            section("The question it leads to, open and answered", question, cx),
            section("A first job: at rest, under the pointer, asked for, and waiting for its agent", jobs(cx), cx),
            section("With no project yet", empty(cx), cx),
            section("In a small window: one line, and without its foot where there's no room", lines(), cx),
            section("Plans: a press anywhere signs in. At rest, hovered, focused, pressed", tiles(), cx),
            section("In use, on its way, stopped, and one that isn't known yet", states(), cx),
            section("Plans that come with a key: at rest, hovered, focused, open, with a key", chips(cx), cx),
        ],
        cx,
    )
}

fn mark(id: &str, size: f32) -> Mark {
    Mark::of_service(id).unwrap_or_else(|| Mark::opencode_provider(id)).size(px(size))
}

fn card(w: f32, h: f32, inner: impl IntoElement, cx: &Context<Gallery>) -> Div {
    div().w(px(w)).h(px(h)).flex_none().rounded(px(work_card::CORNER)).bg(cx.theme().colors.elevated).shadow(cx.theme().card_shadow()).overflow_hidden().child(inner)
}

fn row() -> Div {
    div().flex().flex_wrap().items_start().gap(space::S3)
}

const TRIES: [Try; 3] = [
    Try { from: 0., name: "Before", secs: 4.1, good: false },
    Try { from: 0., name: "First try", secs: 1.9, good: false },
    Try { from: 0., name: "Second try", secs: 0.2, good: true },
];
const CODE: [(CodeLine, &str, f32); 4] = [
    (CodeLine::Same, "function back() {", 0.),
    (CodeLine::Goes, "  form.reset();", 0.),
    (CodeLine::Comes, "  form.restore(draft);", 0.),
    (CodeLine::Same, "}", 0.),
];

fn example(cx: &Context<Gallery>) -> impl IntoElement {
    let k = 1.5;
    row()
        .child(card(400., 380., WorkCard::new("Search is slow", "Codex on the Mac mini").mark(mark("codex", 22. * k)).scale(k).body(work_card::tries(&TRIES, &Time::over(), 400., k, cx)).foot(Standing::Done("Fixed and tested".into()).drawn(k, cx)), cx))
        .child(card(290., 230., WorkCard::new("Sign-up forgets what you typed", "Claude Code on this Mac").mark(mark("claude", 22.)).body(work_card::change(&CODE, &Time::over(), 1., cx)).foot(Standing::AtWork("At work".into()).drawn(1., cx)), cx))
        .child(card(290., 270., WorkCard::new("The calendar stays white", "Grok Build on the server").mark(mark("cursor", 22.)).body(work_card::month("December", "2026", 0.6, 290., 164., 1., cx)).foot(Standing::Back("Sent back: still slow".into()).drawn(1., cx)), cx))
}

fn question(cx: &mut Context<Gallery>) -> impl IntoElement {
    let card = |id: &str, picked: Option<usize>, cx: &mut Context<Gallery>| {
        QuestionCard::new("Friday’s beta is ready. Publish it?", "Three fixes, all tested", "Waits for you")
            .answer(SharedString::from(format!("{id}-yes")), "Publish it", cx.focus_handle(), |_, _, _| {})
            .answer(SharedString::from(format!("{id}-try")), "Let me try it first", cx.focus_handle(), |_, _, _| {})
            .picked(picked)
    };
    row().child(div().w(px(400.)).child(card("question-open", None, cx))).child(div().w(px(400.)).child(card("question-picked", Some(0), cx)))
}

fn changed() -> Vec<ChangedFile> {
    [("src/refunds.ts", 48, 12), ("src/ledger.ts", 21, 4), ("src/refunds.test.ts", 36, 0), ("a-very-long-name/of-a-file/in-a-deep-folder.ts", 3, 3)]
        .map(|(name, added, removed)| ChangedFile { name: name.into(), added: Some(added), removed: Some(removed) })
        .into()
}

fn commits() -> Vec<(SharedString, SharedString)> {
    [("One page instead of three", "5 h"), ("Keep the cart when signing in", "1 d"), ("Show the total with tax", "2 d")].map(|(words, when)| (words.into(), when.into())).into()
}

fn jobs(cx: &Context<Gallery>) -> impl IntoElement {
    let changes = |id: &'static str, foot: Standing| {
        JobCard::new(id, WorkCard::new("Check my changes", "Codex in payments-api").mark(mark("codex", 22.)).body(work_card::files(&changed(), &Time::over(), 1., cx)), foot).on_click(|_, _, _| {})
    };
    let place = |card: JobCard| div().w(px(265.)).h(px(206.)).child(card);
    row()
        .child(place(changes("job-rest", Standing::Fact("9 files changed, not committed".into()))))
        .child(place(changes("job-lit", Standing::Fact("9 files changed, not committed".into())).lit(true)))
        .child(place(changes("job-asked", Standing::AtWork("At work".into())).asked(true)))
        .child(place(
            JobCard::new("job-merge", WorkCard::new("Is checkout-v2 ready to merge?", "Claude Code in web").mark(mark("claude", 22.)).body(work_card::commits(&commits(), &Time::over(), 1., cx)), Standing::Fact("3 commits ahead of main".into()))
                .on_click(|_, _, _| {}),
        ))
        .child(place(
            JobCard::new("job-waits", WorkCard::new("Where did I leave off?", "Claude Code in infra").mark(mark("claude", 22.)).body(work_card::commits(&commits()[..2], &Time::over(), 1., cx)), Standing::Waits("Waits for Claude Code".into()))
                .asked(true),
        ))
        .child(place(changes("job-done", Standing::Done("Read, nothing changed".into())).asked(true)))
}

fn empty(cx: &Context<Gallery>) -> impl IntoElement {
    let icon = |name| kuvo_ui::Icon::new(name).size(kuvo_ui::IconSize::Card).color(cx.theme().colors.icon);
    let place = |card: JobCard| div().w(px(265.)).h(px(206.)).child(card.on_click(|_, _, _| {}));
    let words = |all: &[&'static str]| all.iter().map(|words| SharedString::from(*words)).collect::<Vec<_>>();
    row()
        .child(place(JobCard::new(
            "job-folder",
            WorkCard::new("Choose a folder", "A project that’s on this Mac").mark(icon(kuvo_ui::IconName::Folder)).body(work_card::folders(&words(&["Desktop", "Documents", "Projects"]), &Time::over(), 1., cx)),
            Standing::Fact("Or drop one on this window".into()),
        )))
        .child(place(JobCard::new(
            "job-clone",
            WorkCard::new("Clone a repository", "One that’s online").mark(icon(kuvo_ui::IconName::Branch)).body(work_card::address("github.com/you/project", &Time::over(), 1., cx)),
            Standing::Fact("From GitHub, GitLab or anywhere".into()),
        )))
        .child(place(JobCard::new(
            "job-new",
            WorkCard::new("Start something new", "In an empty folder").mark(icon(kuvo_ui::IconName::Sparkle)).body(work_card::ideas(&words(&["A page about my shop", "A tool that renames my photos", "A small game"]), &Time::over(), 1., cx)),
            Standing::Fact("Tell me what it should do".into()),
        )))
}

fn lines() -> impl IntoElement {
    let line = |id: &'static str| {
        JobCard::new(id, WorkCard::new("Check my changes", "Codex in payments-api").mark(mark("codex", 22.)).one_line(true), Standing::Fact("9 files changed, not committed".into())).on_click(|_, _, _| {})
    };
    div()
        .flex()
        .flex_col()
        .gap(space::S2)
        .child(div().w(px(620.)).h(px(52.)).child(line("line-says")))
        .child(div().w(px(380.)).h(px(52.)).child(line("line-short").says(false)))
}

fn tile(id: &'static str, service: &'static str, name: &'static str, under: &'static str) -> PlanTile {
    PlanTile::new(id, mark(service, 22.), name, under)
}

fn tile_at(tile: PlanTile) -> Div {
    div().w(px(265.)).h(px(TILE)).child(tile)
}

fn tiles() -> impl IntoElement {
    row()
        .child(tile_at(tile("plan-rest", "codex", "ChatGPT", "Runs in Codex").does("Sign In", |_, _, _| {})))
        .child(tile_at(tile("plan-hover", "claude", "Claude", "Runs in Claude Code").does("Sign In", |_, _, _| {}).shown(ShownState::Hovered)))
        .child(tile_at(tile("plan-focus", "cursor", "Grok", "Runs in Grok Build").does("Sign In", |_, _, _| {}).shown(ShownState::Focused)))
        .child(tile_at(tile("plan-press", "antigravity", "Google AI", "Runs in Antigravity").does("Sign In", |_, _, _| {}).shown(ShownState::Pressed)))
}

fn states() -> impl IntoElement {
    row()
        .child(tile_at(tile("plan-ready", "codex", "ChatGPT", "Runs in Codex").ready("Signed in")))
        .child(tile_at(tile("plan-busy", "cursor", "Grok", "Installing Grok Build…").busy(Some(Button::new("plan-busy-stop", "Cancel")))))
        .child(tile_at(tile("plan-browser", "claude", "Claude", "Finish in your browser").busy(Some(Button::new("plan-browser-stop", "Cancel")))))
        .child(tile_at(tile("plan-stopped", "claude", "Claude", "Couldn’t be downloaded").stopped(true).does("Try Again", |_, _, _| {})))
        .child(tile_at(tile("plan-stopping", "cursor", "Grok", "Installing Grok Build…").busy(None)))
        .child(tile_at(tile("plan-unknown", "copilot", "GitHub Copilot", "Runs in OpenCode")))
        .child(tile_at_waiting())
}

fn tile_at_waiting() -> Div {
    div().w(px(265.)).h(px(TILE)).child(PlanTile::waiting("plan-waiting"))
}

fn chips(cx: &Context<Gallery>) -> impl IntoElement {
    let chip = |id: &'static str, service: &'static str, name: &'static str| PlanChip::new(id, name).mark(mark(service, 15.)).on_click(|_, _, _| {});
    div()
        .flex()
        .flex_col()
        .gap(space::S3)
        .child(div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child("Or a plan that comes with a key"))
        .child(
            row()
                .gap(space::S2)
                .child(chip("chip-rest", "alibaba-coding-plan", "Alibaba"))
                .child(chip("chip-hover", "kimi-code-plan-global", "Kimi").shown(ShownState::Hovered))
                .child(chip("chip-focus", "minimax-coding-plan", "MiniMax").shown(ShownState::Focused))
                .child(chip("chip-open", "zai-coding-plan", "Z.AI").selected(true))
                .child(chip("chip-ready", "tencent-coding-plan", "Tencent").ready(true))
                .child(PlanChip::new("chip-any", "Another provider").on_click(|_, _, _| {})),
        )
}
