//! A session's pull request in the sidebar (#5481): one coloured mark in a column just before the
//! time, and the card a row shows when the pointer rests on it (where it stands, its folder and
//! branch, its model, and the pull request as one line).
//!
//! The computer picks a pull request's one state and its words (`pull.display`); this draws them.
//! It never works out which state a pull request is in, or what to say of it.

use std::collections::HashMap;
use std::time::Duration;

use gpui::{AnyElement, App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement, Styled, Task, div, prelude::FluentBuilder as _, px};
use kuvo_box::models::{ModelState, effort_title};
use kuvo_box::sessions::{Pull, PullState};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextRole,
    anchor::{Placement, Popover},
    theme::{APCA_FAINT, APCA_MARK, ensure_minimum_contrast, space},
};

use crate::session_menu::session_from_row_key;
use crate::workspace::Workspace;

/// How long the pointer rests on a row before its card shows.
const REST: Duration = Duration::from_millis(350);

/// The mark's column: one icon wide, kept on every row so the marks line up.
pub const SLOT: IconSize = IconSize::XSmall;

/// The width the time keeps, right-aligned, so the marks before it form one column.
pub const TIME_WIDTH: f32 = 24.;

/// What the row under the pointer shows of its session, and what's read for it.
#[derive(Default)]
pub struct Card {
    /// The row (its key) whose card shows now.
    shown: Option<String>,
    resting: Option<Task<()>>,
    /// Each session's model as its computer last said it, read when its row was hovered.
    models: HashMap<String, Model>,
    /// The folder its computer calls home, to show a path from it.
    home: Option<String>,
    reading: Option<Task<()>>,
}

/// A session's model, as a card says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub name: String,
    pub effort: Option<String>,
    /// The mark to draw beside it (a service's), where Kuvo has one.
    pub service: Option<String>,
}

impl Model {
    fn of(state: &ModelState) -> Option<Model> {
        let model = state.model.as_ref()?;
        let name = state.name.clone().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| model.id.clone());
        let effort = model.variant.as_deref().or(state.effective_effort.as_deref()).filter(|level| !level.trim().is_empty()).map(effort_title);
        Some(Model { name, effort, service: crate::work_bars::provider_from_model_state(state) })
    }
}

impl Card {
    /// Whether `row` shows its card now.
    pub fn shows(&self, row: &str) -> bool {
        self.shown.as_deref() == Some(row)
    }

    pub fn model(&self, session: &str) -> Option<&Model> {
        self.models.get(session)
    }

    /// A folder as it reads from its computer's home, once that's known.
    pub fn folder(&self, path: &str) -> String {
        match &self.home {
            Some(home) => crate::first_run::from_home(path, home),
            None => path.to_owned(),
        }
    }

    /// Takes the card away (the pointer left, or what the row showed went).
    pub fn hide(&mut self) {
        self.shown = None;
        self.resting = None;
    }
}

/// The pointer moved onto `row` (or off every row): its card shows once the pointer rests, and
/// its model is read meanwhile.
pub fn rest_on_row(workspace: &mut Workspace, row: Option<&str>, cx: &mut Context<Workspace>) {
    workspace.card_mut().hide();
    let Some(row) = row.filter(|row| row.starts_with("session-")) else { return };
    let Some(id) = session_from_row_key(row).map(str::to_owned) else { return };
    // (Another computer's session: its folder and model aren't this one's to say.)
    if workspace.client().gate().is_held() || workspace.listing().computer_of(&id).is_some() {
        return;
    }
    read_model(workspace, &id, cx);
    let row = row.to_owned();
    if !workspace.live() {
        workspace.card_mut().shown = Some(row);
        return;
    }
    workspace.card_mut().resting = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(REST).await;
        this.update(cx, |this, cx| {
            if this.session_menu().hovered_row.as_deref() == Some(row.as_str()) {
                this.card_mut().shown = Some(row);
                cx.notify();
            }
        })
        .ok();
    }));
}

fn read_model(workspace: &mut Workspace, session: &str, cx: &mut Context<Workspace>) {
    let client = workspace.client().clone();
    let id = session.to_owned();
    let need_home = workspace.card().home.is_none();
    let read = move |client: kuvo_box::BoxClient, id: String| {
        let model = client.session_models(&[id.as_str()]).ok().and_then(|mut states| states.remove(&id)).as_ref().and_then(Model::of);
        let home = need_home.then(|| client.suggested_folders().ok().map(|folders| folders.home)).flatten();
        (model, home)
    };
    let take = |card: &mut Card, id: String, (model, home): (Option<Model>, Option<String>)| {
        if let Some(model) = model {
            card.models.insert(id, model);
        }
        if home.is_some() {
            card.home = home;
        }
    };
    if !workspace.live() {
        let read = read(client, id.clone());
        take(workspace.card_mut(), id, read);
        return;
    }
    let task = cx.background_executor().spawn({
        let id = id.clone();
        async move { read(client, id) }
    });
    workspace.card_mut().reading = Some(cx.spawn(async move |this, cx| {
        let read = task.await;
        this.update(cx, |this, cx| {
            take(this.card_mut(), id, read);
            cx.notify();
        })
        .ok();
    }));
}

/// The glyph a state draws. None for a state a newer computer names that this doesn't know.
pub fn glyph(state: PullState) -> Option<IconName> {
    Some(match state {
        PullState::Draft => IconName::PullRequestDraft,
        PullState::Running => IconName::ChecksRunning,
        PullState::WaitingReview => IconName::PullRequest,
        PullState::ChangesRequested => IconName::ChangesRequested,
        PullState::Approved => IconName::Check,
        PullState::Failing => IconName::ChecksFailed,
        PullState::Conflicts => IconName::Conflicts,
        PullState::Merged => IconName::Merge,
        PullState::Closed => IconName::PullRequestClosed,
        PullState::Unknown => return None,
    })
}

/// A state's colour: red to fix, amber to wait on, green to merge or review, violet merged, grey
/// nothing to do.
fn tint(state: PullState, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match state {
        PullState::Draft | PullState::Unknown => c.text_faint,
        PullState::WaitingReview | PullState::Approved => c.success,
        PullState::Running | PullState::ChangesRequested => c.warning,
        PullState::Failing | PullState::Conflicts | PullState::Closed => c.danger,
        PullState::Merged => c.art.parts[3],
    }
}

/// The slot before a row's time: the state's mark where it has a pull request, else empty (but
/// still there, so every row's marks and times line up).
pub fn slot(session: &str, pull: Option<&Pull>, row_bg: Option<Hsla>, cx: &App) -> AnyElement {
    let state = pull.and_then(|pull| pull.display.as_ref()).map(|display| display.state);
    let mark = state.and_then(|state| glyph(state).map(|glyph| (state, glyph)));
    let selector = mark.map(|(state, _)| format!("pull-mark-{session}-{}", state.wire()));
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(SLOT.pixels())
        .when_some(selector, |d, selector| d.debug_selector(move || selector))
        .children(mark.map(|(state, glyph)| {
            let color = tint(state, cx);
            Icon::new(glyph).size(SLOT).color(row_bg.map_or(color, |bg| ensure_minimum_contrast(color, bg, APCA_MARK)))
        }))
        .into_any_element()
}

/// What a card says of a session.
pub struct Seen<'a> {
    pub session: &'a str,
    pub running: bool,
    pub asked: bool,
    /// Since when it's been still, as a row says it (`20m`); none while it's at work.
    pub since: Option<String>,
    pub folder: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub pull: Option<&'a Pull>,
    pub model: Option<&'a Model>,
}

/// The card beside a row: where the session stands (a pill) and since when; its folder, branch and
/// model; then its pull request, as one line, and one quiet line for each other thing it says.
pub fn card(seen: Seen, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = theme.colors.clone();
    let display = seen.pull.and_then(|pull| pull.display.as_ref());
    let (pill, tone) = if seen.asked {
        ("Waiting on you", Some(c.warning))
    } else if seen.running {
        ("At work", None)
    } else if display.is_some_and(|display| display.state == PullState::Approved) {
        // (The computer's own words for it.)
        (display.map_or("Ready to merge", |display| display.words.as_str()), Some(c.success))
    } else {
        ("Idle", None)
    };
    let (pill_bg, pill_fg) = match tone {
        Some(tone) => {
            let bg = c.elevated.blend(tone.opacity(0.16));
            (bg, ensure_minimum_contrast(tone, bg, APCA_FAINT + 15.))
        }
        None => (c.elevated.blend(c.hover), c.text_muted),
    };
    let since = match (seen.running, seen.since.as_deref()) {
        (true, _) => "now".to_owned(),
        (false, Some("now")) => "now".to_owned(),
        (false, Some(since)) => format!("{since} ago"),
        (false, None) => String::new(),
    };
    let line = |mark: AnyElement, words: AnyElement| {
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .min_w_0()
            .child(div().flex().flex_none().items_center().justify_center().size(IconSize::Nav.pixels()).child(mark))
            .child(words)
            .into_any_element()
    };
    let icon = |name: IconName| Icon::new(name).size(IconSize::Nav).color(c.icon).into_any_element();
    let text = |kind: &str, words: &str| {
        let selector = format!("session-card-{kind}-{words}");
        div().debug_selector(move || selector).min_w_0().truncate().text_color(c.text).child(words.to_owned()).into_any_element()
    };
    let model_line = seen.model.map(|model| {
        let mark = model
            .service
            .as_deref()
            .and_then(kuvo_ui::icon::provider_mark)
            .map(|(service, path)| kuvo_ui::icon::Mark::new(path).icon_size(IconSize::Nav).color(kuvo_ui::icon::mark_color(service).unwrap_or(c.icon)).into_any_element())
            .unwrap_or_else(|| icon(IconName::Bolt));
        let words = div()
            .flex()
            .min_w_0()
            .gap(space::S1_5)
            .child({
                let selector = format!("session-card-model-{}", model.name);
                div().debug_selector(move || selector).min_w_0().truncate().text_color(c.text).child(model.name.clone())
            })
            .children(model.effort.clone().map(|effort| div().flex_none().text_color(c.text_faint).child(effort)))
            .into_any_element();
        line(mark, words)
    });

    let red = ensure_minimum_contrast(c.danger, c.elevated, APCA_FAINT + 15.);
    let green = ensure_minimum_contrast(c.success, c.elevated, APCA_FAINT + 15.);
    let words_color = |state: PullState| match state {
        PullState::Draft | PullState::WaitingReview | PullState::Unknown => c.text_muted,
        PullState::Running | PullState::ChangesRequested => c.warning_text,
        PullState::Approved => green,
        PullState::Failing | PullState::Conflicts | PullState::Closed => red,
        PullState::Merged => c.art.parts[3],
    };
    let pull_line = seen.pull.zip(display).and_then(|(pull, display)| {
        let mark = Icon::new(glyph(display.state)?).size(IconSize::Nav).color(tint(display.state, cx)).into_any_element();
        let size = div()
            .flex()
            .flex_none()
            .gap(space::S1)
            .children(pull.additions.map(|added| div().text_color(c.diff_added).child(format!("+{added}"))))
            .children(pull.deletions.filter(|removed| *removed > 0).map(|removed| div().text_color(c.diff_removed).child(format!("−{removed}"))));
        let words = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(space::S2)
            .child(div().flex_none().text_color(c.text).child(format!("PR #{}", pull.number)))
            .child({
                let selector = format!("pull-words-{}", display.words);
                div().debug_selector(move || selector).min_w_0().truncate().text_color(words_color(display.state)).child(display.words.clone())
            })
            .child(div().flex_1())
            .child(size)
            .into_any_element();
        let selector = format!("pull-card-{}-{}", seen.session, display.state.wire());
        Some(
            div()
                .debug_selector(move || selector)
                .flex()
                .flex_col()
                .gap(space::S0_5)
                .child(line(mark, words))
                .children(display.also.iter().map(|said| {
                    let said_selector = format!("pull-card-also-{said}");
                    div()
                        .debug_selector(move || said_selector)
                        .pl(IconSize::Nav.pixels() + space::S2)
                        .text_role(TextRole::Meta)
                        .text_color(c.warning_text)
                        .child(said.clone())
                }))
                .into_any_element(),
        )
    });

    let session = seen.session.to_owned();
    div()
        .debug_selector(move || format!("session-card-{session}"))
        .w(px(320.))
        .p(space::S3)
        .flex()
        .flex_col()
        .gap(space::S2)
        .rounded(px(10.))
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow())
        .text_role(TextRole::RowLabel)
        .child(
            div()
                .flex()
                .items_center()
                .mb(space::S0_5)
                .child({
                    let selector = format!("session-card-pill-{pill}");
                    div().debug_selector(move || selector).px(space::S1_5).py(px(1.)).rounded(px(5.)).bg(pill_bg).text_role(TextRole::Meta).text_color(pill_fg).child(pill.to_owned())
                })
                .child(div().flex_1())
                .child(div().text_role(TextRole::Meta).text_color(c.text_faint).child(since)),
        )
        .children(seen.folder.map(|folder| line(icon(IconName::Folder), text("folder", folder))))
        .children(seen.branch.map(|branch| line(icon(IconName::Branch), text("branch", branch))))
        .children(model_line)
        .children(pull_line)
        .into_any_element()
}

/// Puts the card beside its row, to its right and top-aligned with it.
pub fn beside(session: &str, card: AnyElement) -> AnyElement {
    Popover::new(gpui::SharedString::from(format!("session-card-{session}-motion")), Placement::beside(), card).into_any_element()
}
