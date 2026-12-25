//! A session's pull request in the sidebar (#5481): one coloured mark in a column just before the
//! time, and the card a row shows when the pointer rests on it (where it stands, its folder and
//! branch, its model, and the pull request as one line).
//!
//! The computer picks a pull request's one state and its words (`pull.display`); this draws them.
//! It never works out which state a pull request is in, or what to say of it.

use kuvo_ui::{Raised as _, popover::ROW_SIDE};
use std::collections::HashMap;
use std::time::Duration;

use gpui::{AnyElement, App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, Styled, Task, div, prelude::FluentBuilder as _, px};
use kuvo_box::models::{ModelState, effort_beside};
use kuvo_box::sessions::{Pull, PullState};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    anchor::{Placement, Popover},
    status_dot,
    theme::{APCA_FAINT, APCA_MARK, ensure_minimum_contrast, radius, space},
};

use crate::dots::Dot;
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
    homes: HashMap<Option<String>, String>,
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
        let effort = effort_beside(model.variant.as_deref(), state.effective_effort.as_deref());
        Some(Model { name, effort, service: state.provider.clone() })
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
    pub fn folder(&self, owner: Option<&str>, path: &str) -> String {
        match self.homes.get(&owner.map(str::to_owned)) {
            Some(home) => from_home(path, home),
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
/// its model is read meanwhile. A page's row has none: it's as wide as the page, so its title is
/// whole and there's no room for a card beside it.
pub fn rest_on_row(workspace: &mut Workspace, row: Option<&str>, cx: &mut Context<Workspace>) {
    workspace.card_mut().hide();
    let Some(row) = row.filter(|row| row.strip_prefix("session-").and_then(|row| row.split(':').next()).is_some_and(|section| !crate::sidebar::on_page(section))) else { return };
    let Some(id) = session_from_row_key(row).map(str::to_owned) else { return };
    if workspace.client().gate().is_held() {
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
    let Some(client) = workspace.client_for(session) else { return };
    let owner = workspace.action_owner(session).map(str::to_owned);
    let id = session.to_owned();
    let need_home = !workspace.card().homes.contains_key(&owner);
    let read = move |client: kuvo_box::BoxClient, id: String| {
        let model = client.session_models(&[id.as_str()]).ok().and_then(|mut states| states.remove(&id)).as_ref().and_then(Model::of);
        let home = need_home.then(|| client.suggested_folders().ok().map(|folders| folders.home)).flatten();
        (model, home)
    };
    let take = move |card: &mut Card, id: String, (model, home): (Option<Model>, Option<String>)| {
        if let Some(model) = model {
            card.models.insert(id, model);
        }
        if let Some(home) = home {
            card.homes.insert(owner, home);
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

/// A state's colour: red to fix, amber where changes were asked for, green to merge or review,
/// violet merged, grey nothing to do (checks still running go on by themselves).
fn tint(state: PullState, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match state {
        PullState::Draft | PullState::Running | PullState::Unknown => c.text_faint,
        PullState::WaitingReview | PullState::Approved => c.success,
        PullState::ChangesRequested => c.warning,
        PullState::Failing | PullState::Conflicts | PullState::Closed => c.danger,
        PullState::Merged => c.art.parts[3],
    }
}

/// A state's colour in the sidebar: only where you have something to do (red to fix, amber where
/// changes were asked for). Everything else goes on by itself, in grey.
fn row_tint(state: PullState, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match state {
        PullState::Failing | PullState::Conflicts => c.danger,
        PullState::ChangesRequested => c.warning,
        PullState::Draft | PullState::WaitingReview | PullState::Running | PullState::Approved | PullState::Merged | PullState::Closed | PullState::Unknown => c.icon,
    }
}

/// [`row_tint`] for a state as its computer names it, for tests.
#[cfg(feature = "stand-in")]
pub fn row_color(state: &str, cx: &App) -> Hsla {
    row_tint(serde_json::from_value(serde_json::json!(state)).unwrap_or(PullState::Unknown), cx)
}

/// [`tint`] for a state as its computer names it, for tests.
#[cfg(feature = "stand-in")]
pub fn card_color(state: &str, cx: &App) -> Hsla {
    tint(serde_json::from_value(serde_json::json!(state)).unwrap_or(PullState::Unknown), cx)
}

/// The mark before a row's time where its session has a pull request; none (and no room kept)
/// where it hasn't.
pub fn slot(session: &str, pull: Option<&Pull>, row_bg: Option<Hsla>, cx: &App) -> Option<AnyElement> {
    let state = pull?.display.as_ref()?.state;
    let glyph = glyph(state)?;
    let selector = format!("pull-mark-{session}-{}", state.wire());
    let color = row_tint(state, cx);
    Some(div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(SLOT.pixels())
        .debug_selector(move || selector)
        .child(Icon::new(glyph).size(SLOT).color(row_bg.map_or(color, |bg| ensure_minimum_contrast(color, bg, APCA_MARK))))
        .into_any_element())
}

/// What a card says of a session.
pub struct Seen<'a> {
    pub session: &'a str,
    pub title: &'a str,
    /// The computer it runs on, as its row names it.
    pub computer: &'a str,
    pub running: bool,
    pub asked: bool,
    pub folder: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub pull: Option<&'a Pull>,
    pub model: Option<&'a Model>,
    /// When it last changed, in the sidebar's relative words (`5h ago`).
    pub updated: Option<&'a str>,
}

/// A pull request's repository as `owner/repo`, read from its GitHub page.
fn repo_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (_, path) = rest.split_once('/')?;
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    if !parts.any(|part| part == "pull") {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// The word for a pull request's state, as GitHub names it. None for a state a newer computer
/// names that this doesn't know.
fn state_word(state: PullState) -> Option<&'static str> {
    match state {
        PullState::Draft => Some("draft"),
        PullState::Merged => Some("merged"),
        PullState::Closed => Some("closed"),
        PullState::WaitingReview | PullState::Running | PullState::ChangesRequested | PullState::Approved | PullState::Failing | PullState::Conflicts => Some("open"),
        PullState::Unknown => None,
    }
}

/// How a session stands, as its dot says it: none for one that's still.
fn standing(seen: &Seen) -> Option<Dot> {
    if seen.asked {
        Some(Dot::NeedsYou)
    } else if seen.running {
        Some(Dot::AtWork)
    } else {
        None
    }
}

/// Every label a card's rows can carry; the label column is as wide as the longest.
const ROW_LABELS: [&str; 6] = ["Folder", "Branch", "Changes", "Status", "Model", "Updated"];

/// The card beside a row: a header with a tinted tile of its state glyph, its title and where it
/// is; then an inset panel of label/value rows for what's known: folder, branch, changes, pull
/// request, model and when it last changed.
pub fn card(seen: Seen, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let c = theme.colors.clone();
    let display = seen.pull.and_then(|pull| pull.display.as_ref());
    let pull_state = display.map(|display| display.state);
    let standing = standing(&seen);
    let session_state = standing.map_or("Idle", Dot::words);
    // (Its pull request's glyph; with none, its dot, or a quiet speech mark where it's still.)
    let (state_glyph, state_tint) = match (pull_state.and_then(glyph), standing) {
        (Some(shade), _) => (Some(shade), tint(pull_state.unwrap_or(PullState::Unknown), cx)),
        (None, Some(dot)) => (None, dot.color(cx)),
        (None, None) => (Some(IconName::Message), c.text_muted),
    };
    let tile_bg = c.elevated.blend(state_tint.opacity(0.16));
    let glyph_color = ensure_minimum_contrast(state_tint, tile_bg, APCA_MARK);
    let detail = match seen.pull {
        Some(pull) => {
            let mut line = match pull.url.as_deref().and_then(repo_from_url) {
                Some(repo) => format!("{repo}#{}", pull.number),
                None => format!("#{}", pull.number),
            };
            if let Some(word) = pull_state.and_then(state_word) {
                line.push_str(" · ");
                line.push_str(word);
            }
            line
        }
        None => format!("{} · {session_state}", seen.computer),
    };
    let panel_bg = c.elevated.blend(c.selected);
    let chip_bg = c.element_raised;
    let title_text = seen.title.to_owned();
    let title_selector = format!("session-card-title-{}", seen.title);
    let detail_selector = format!("session-card-subtitle-{detail}");
    let header = div()
        .debug_selector(|| "session-card-header".into())
        .flex()
        .items_center()
        .gap(space::S2)
        .w_full()
        .min_w_0()
        .px(ROW_SIDE)
        .pt(ROW_SIDE)
        .pb(space::S3)
        .child(
            div()
                .debug_selector(|| "session-card-tile".into())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded(radius::NAV)
                .bg(tile_bg)
                .map(|tile| match (state_glyph, standing) {
                    (Some(shade), _) => tile.child(Icon::new(shade).size(IconSize::Card).color(glyph_color)),
                    (None, Some(dot)) => tile.child(dot.row_on(tile_bg, cx)),
                    (None, None) => tile,
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .debug_selector(move || title_selector)
                        .text_role(TextRole::RowTitle)
                        .text_color(c.text)
                        .min_w_0()
                        .truncate()
                        .child(title_text),
                )
                .child(
                    div()
                        .debug_selector(move || detail_selector)
                        .text_role(TextRole::RowDetail)
                        .text_color(c.text_muted)
                        .min_w_0()
                        .truncate()
                        .child(detail),
                ),
        );

    let red = ensure_minimum_contrast(c.danger, panel_bg, APCA_FAINT + 15.);
    let green = ensure_minimum_contrast(c.success, panel_bg, APCA_FAINT + 15.);
    let words_color = |state: PullState| match state {
        PullState::Draft | PullState::Running | PullState::WaitingReview | PullState::Unknown => c.text_muted,
        PullState::ChangesRequested => c.warning_text,
        PullState::Approved => green,
        PullState::Failing | PullState::Conflicts | PullState::Closed => red,
        PullState::Merged => c.art.parts[3],
    };
    // The label column is as wide as the longest label a card can show, plus a hair for rounding.
    let label_width = ROW_LABELS.iter().map(|label| kuvo_ui::path::text_width(label, TypeSize::Small.size(), cx)).fold(px(0.), Pixels::max) + px(1.);
    let row = |key: &'static str, label: &'static str, value: AnyElement| -> gpui::Div {
        let selector = format!("session-card-row-{key}");
        let label_selector = format!("session-card-label-{key}");
        div()
            .debug_selector(move || selector)
            .flex()
            .items_start()
            .gap(space::S3)
            .child(div().debug_selector(move || label_selector).flex_none().w(label_width).whitespace_nowrap().text_role(TextRole::RowLabel).text_color(c.text_muted).child(label))
            .child(div().flex().flex_1().min_w_0().overflow_hidden().text_role(TextRole::RowLabel).text_color(c.text).child(value))
    };
    let mut rows: Vec<AnyElement> = Vec::new();

    if let Some(folder) = seen.folder {
        let selector = format!("session-card-folder-{folder}");
        let text = folder.to_owned();
        rows.push(
            row("folder", "Folder", div().debug_selector(move || selector).min_w_0().truncate().child(text).into_any_element()).into_any_element(),
        );
    }

    let base = seen.pull.and_then(|pull| pull.base_branch.as_deref());
    if let Some(head) = seen.branch.or_else(|| seen.pull.and_then(|pull| pull.branch.as_deref())) {
        let chip = |branch: &str, selector: String| -> AnyElement {
            let text = branch.to_owned();
            div()
                .debug_selector(move || selector)
                .flex()
                .items_center()
                .min_w_0()
                .rounded(radius::SMALL)
                .bg(chip_bg)
                .px(space::S1_5)
                .py(px(1.))
                .text_mono(TypeSize::Small)
                .text_color(c.text)
                .overflow_hidden()
                .child(div().min_w_0().truncate().child(text))
                .into_any_element()
        };
        let mut branches = div()
            .flex()
            .items_center()
            .gap(space::S2)
            .min_w_0()
            .child(chip(head, format!("session-card-branch-{head}")));
        if let Some(base) = base {
            branches = branches
                .child(div().flex_none().child(Icon::new(IconName::ArrowRight).size(IconSize::XSmall).color(c.text_faint)))
                .child(chip(base, format!("session-card-base-{base}")));
        }
        rows.push(row("branch", "Branch", branches.into_any_element()).into_any_element());
    }

    if let Some(pull) = seen.pull {
        let (added, removed) = (pull.additions, pull.deletions);
        if added.is_some() || removed.is_some() {
            let mut counts = div().flex().items_center().gap(space::S2).flex_none();
            if let Some(added) = added {
                let selector = format!("session-card-added-+{added}");
                counts = counts.child(div().debug_selector(move || selector).text_color(c.diff_added).child(format!("+{added}")));
            }
            if let Some(removed) = removed.filter(|removed| *removed > 0) {
                let selector = format!("session-card-removed-−{removed}");
                counts = counts.child(div().debug_selector(move || selector).text_color(c.diff_removed).child(format!("−{removed}")));
            }
            let mut line = div().flex().items_center().gap(space::S3).min_w_0().child(counts);
            if let (Some(added), Some(removed)) = (added, removed) {
                let total = added.saturating_add(removed);
                if total > 0 {
                    let mut green_blocks = ((added * 5 + total / 2) / total) as usize;
                    if added > 0 && removed > 0 {
                        green_blocks = green_blocks.clamp(1, 4);
                    }
                    let red_blocks = 5 - green_blocks;
                    let selector = format!("session-card-bar-{green_blocks}-{red_blocks}");
                    let mut bar = div().debug_selector(move || selector).flex().items_center().gap(px(2.)).flex_none();
                    for _ in 0..green_blocks {
                        bar = bar.child(div().size(px(8.)).rounded(px(2.)).bg(c.diff_added));
                    }
                    for _ in 0..red_blocks {
                        bar = bar.child(div().size(px(8.)).rounded(px(2.)).bg(c.diff_removed));
                    }
                    line = line.child(bar);
                }
            }
            rows.push(row("changes", "Changes", line.into_any_element()).into_any_element());
        }
    }

    if let Some(display) = display {
        let mut lines = div().flex().flex_col().gap(space::S0_5).min_w_0();
        let selector = format!("pull-words-{}", display.words);
        let card_selector = format!("pull-card-{}-{}", seen.session, display.state.wire());
        let first = div()
            .debug_selector(move || card_selector)
            .flex()
            .items_center()
            .gap(space::S2)
            .min_w_0()
            .child(div().debug_selector(|| "session-card-status-dot".into()).flex_none().child(status_dot(tint(display.state, cx))))
            .child(
                div()
                    .debug_selector(move || selector)
                    .min_w_0()
                    .truncate()
                    .text_color(words_color(display.state))
                    .child(display.words.clone()),
            );
        lines = lines.child(first);
        for said in &display.also {
            let selector = format!("pull-card-also-{said}");
            lines = lines.child(
                div()
                    .debug_selector(move || selector)
                    .pl(px(7.) + space::S2)
                    .text_role(TextRole::RowDetail)
                    .text_color(c.warning_text)
                    .min_w_0()
                    .truncate()
                    .child(said.clone()),
            );
        }
        rows.push(row("status", "Status", lines.into_any_element()).into_any_element());
    }

    if let Some(model) = seen.model {
        let mark = model
            .service
            .as_deref()
            .and_then(kuvo_ui::icon::provider_mark)
            .map(|(service, path)| {
                kuvo_ui::icon::Mark::new(path)
                    .icon_size(IconSize::Nav)
                    .color(kuvo_ui::icon::mark_color(service).unwrap_or(c.icon))
                    .into_any_element()
            })
            .unwrap_or_else(|| Icon::new(IconName::Bolt).size(IconSize::Nav).color(c.icon).into_any_element());
        let name_selector = format!("session-card-model-{}", model.name);
        let name = model.name.clone();
        let words = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(space::S1_5)
            .child(div().debug_selector(move || name_selector).min_w_0().truncate().text_color(c.text).child(name))
            .children(model.effort.clone().map(|effort| div().flex_none().text_color(c.text_faint).child(effort)));
        let value = div().flex().items_center().gap(space::S2).min_w_0().child(mark).child(words);
        rows.push(row("model", "Model", value.into_any_element()).into_any_element());
    }

    if let Some(updated) = seen.updated.filter(|updated| !updated.is_empty()) {
        let selector = format!("session-card-updated-{updated}");
        let text = updated.to_owned();
        rows.push(
            row("updated", "Updated", div().debug_selector(move || selector).min_w_0().truncate().child(text).into_any_element()).into_any_element(),
        );
    }

    let session = seen.session.to_owned();
    let mut root = div()
        .debug_selector(move || format!("session-card-{session}"))
        .w(px(432.))
        .flex()
        .flex_col()
        .popover_surface(cx)
        .text_role(TextRole::RowLabel)
        .child(header);
    if !rows.is_empty() {
        let panel = div()
            .debug_selector(|| "session-card-panel".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(space::S3)
            .py(space::S4)
            .px(kuvo_ui::popover::bordered_row_side())
            .rounded(radius::NAV)
            .border_1()
            .border_color(c.border)
            .bg(panel_bg)
            .children(rows);
        root = root.child(panel);
    }
    root.into_any_element()
}

/// Puts the card beside its row, to its right and top-aligned with it.
pub fn beside(session: &str, card: AnyElement) -> AnyElement {
    Popover::new(gpui::SharedString::from(format!("session-card-{session}-motion")), Placement::beside(), card).into_any_element()
}

/// A path as it reads from the computer's home folder (`~/Projects/api`), where it's in it.
fn from_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_reads_from_the_home_folder() {
        assert_eq!(from_home("/Users/sam/Projects/api", "/Users/sam"), "~/Projects/api");
        assert_eq!(from_home("/Users/sam", "/Users/sam/"), "~");
        // (Another folder that only starts the same, and one outside it, read whole.)
        assert_eq!(from_home("/Users/samantha/api", "/Users/sam"), "/Users/samantha/api");
        assert_eq!(from_home("/srv/api", "/home/sam"), "/srv/api");
        assert_eq!(from_home("/srv/api", ""), "/srv/api");
    }
}
