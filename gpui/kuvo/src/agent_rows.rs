//! The coding agents' rows, as the box words them (`kuvo/setup/ready`'s `welcome`, #5629): one
//! single-line row per agent, the same for every agent: its mark, its name, and at the end how it
//! stands (a green dot and "Ready", an amber dot and "Signed out", or a muted "Not installed") with
//! the one thing it offers, or its busy words with a spinner while that goes. Ready agents first,
//! the box's first few, the rest behind one toggle row; then the signed-out ones, always shown;
//! then those to install, behind a quiet disclosure under the list where the box folds them.
//!
//! Drawn by one function ([`agent_rows`]) for any view: the first run's welcome draws it, and
//! Chief's greeting can draw the same under it. The view keeps what's open and what's under way,
//! and is told what's pressed ([`Pressed`]).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::setup::{AgentAction, AgentRow, AgentState, Welcome};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    small::spinner,
    theme::{radius, space},
};

/// How big an agent's mark is.
const MARK: f32 = 20.;

/// What a view says of its rows as they're drawn.
pub struct Shown<'a> {
    pub welcome: &'a Welcome,
    /// The agents whose action is under way, by id: their action's busy words show.
    pub busy: &'a HashSet<String>,
    /// The agent whose sign-in is open, with what's drawn under its row (the sign-in itself).
    pub under: Option<(String, AnyElement)>,
    /// What went wrong with an agent's action, by id, under its row.
    pub problems: &'a HashMap<String, String>,
    /// Whether this app runs on the box's computer (an action marked `here` is offered only there).
    pub here: bool,
    /// The ready rows past the box's first few are shown.
    pub ready_open: bool,
    /// The agents to install are shown.
    pub install_open: bool,
}

/// What's pressed among the rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// An agent's action (its id, and the action).
    Act(String, AgentAction),
    /// Cancel on an agent whose sign-in is open.
    Cancel(String),
    /// The ready rows' toggle.
    ReadyFold,
    /// The agents to install's disclosure.
    InstallFold,
}

pub type OnPress = Rc<dyn Fn(Pressed, &mut Window, &mut App)>;

/// The rows, in their lists, with the disclosure under them where the box folds the agents to
/// install. Nothing where the box lists no agent (never an empty box).
pub fn agent_rows(mut shown: Shown, on: OnPress, cx: &App) -> Vec<AnyElement> {
    let welcome = shown.welcome;
    let ready: Vec<&AgentRow> = welcome.agents.iter().filter(|row| row.state == AgentState::Ready).collect();
    let signed_out = welcome.agents.iter().filter(|row| !matches!(row.state, AgentState::Ready | AgentState::NotInstalled));
    let to_install: Vec<&AgentRow> = welcome.agents.iter().filter(|row| row.state == AgentState::NotInstalled).collect();

    let mut rows: Vec<AnyElement> = Vec::new();
    let after = welcome.ready_fold.as_ref().map_or(ready.len(), |fold| fold.after);
    let shown_ready = if shown.ready_open { ready.len() } else { after.min(ready.len()) };
    for row in &ready[..shown_ready] {
        rows.push(agent_row(row, &mut shown, &on, cx));
    }
    if let Some(fold) = welcome.ready_fold.as_ref().filter(|_| ready.len() > after) {
        rows.push(fold_row(&fold.words, shown.ready_open, &on, cx));
    }
    for row in signed_out {
        rows.push(agent_row(row, &mut shown, &on, cx));
    }
    let mut lists = Vec::new();
    match &welcome.install_fold {
        // (None installed: those to install are the list itself.)
        None => {
            for row in &to_install {
                rows.push(agent_row(row, &mut shown, &on, cx));
            }
            if !rows.is_empty() {
                lists.push(list("agent-rows", rows, cx));
            }
        }
        Some(fold) => {
            if !rows.is_empty() {
                lists.push(list("agent-rows", rows, cx));
            }
            if !to_install.is_empty() {
                lists.push(disclosure(&fold.words, shown.install_open, &on, cx));
                if shown.install_open {
                    let rows = to_install.iter().map(|row| agent_row(row, &mut shown, &on, cx)).collect();
                    lists.push(list("agent-rows-install", rows, cx));
                }
            }
        }
    }
    lists
}

/// Rows in a list, divided by hairlines (as the first run's lists are).
fn list(id: &'static str, rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mut card = div().debug_selector(move || id.into()).flex().flex_col().flex_none().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        card = card.child(div().when(ix > 0, |d| d.border_t_1().border_color(c.border)).child(row));
    }
    card.into_any_element()
}

/// An agent's mark: its service's, else its name's first letter in a small round tile.
fn mark(row: &AgentRow, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let size = px(MARK);
    match row.icon.as_deref().and_then(kuvo_ui::icon::Mark::of_service) {
        Some(mark) => div().flex().flex_none().items_center().justify_center().size(size).child(mark.size(size)).into_any_element(),
        None => {
            let letter = row.name.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default();
            div().flex().flex_none().items_center().justify_center().size(size).rounded(radius::PILL).bg(c.sunken).border_1().border_color(c.border).text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(letter).into_any_element()
        }
    }
}

/// A small round dot of `color`, before a row's words.
fn dot(color: gpui::Hsla) -> AnyElement {
    div().flex_none().size(px(6.)).rounded(radius::PILL).bg(color).into_any_element()
}

/// What a row ends in: its busy words with a spinner while its action goes (with Cancel while its
/// sign-in is open), else how it stands and what it offers.
fn row_end(row: &AgentRow, shown: &Shown, open: bool, on: &OnPress, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let id = row.id.clone();
    let end = div().flex().flex_none().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted);
    if let Some(action) = row.action.as_ref().filter(|_| open || shown.busy.contains(&row.id)) {
        let selector = format!("agent-row-{id}-busy");
        return end
            .child(div().debug_selector(move || selector).flex().items_center().gap(space::S1_5).child(spinner(SharedString::from(format!("agent-row-{id}-spinner")), IconSize::Nav, c.text_muted)).child(action.busy.clone()))
            .when(open, |d| {
                let on = on.clone();
                let id = id.clone();
                d.child(Button::new(SharedString::from(format!("agent-row-{id}-cancel")), "Cancel").ghost().quiet().size(ButtonSize::Small).on_click(move |_, window, cx| on(Pressed::Cancel(id.clone()), window, cx)))
            })
            .into_any_element();
    }
    let selector = format!("agent-row-{id}-words");
    let words = div().debug_selector(move || selector).child(row.words.clone());
    let end = match row.state {
        AgentState::Ready => end.child(dot(c.success)).child(words),
        AgentState::NotInstalled => end.child(words),
        AgentState::SignedOut | AgentState::Other => end.child(dot(c.warning)).child(words),
    };
    let offered = row.action.clone().filter(|action| action.offered(shown.here));
    end.children(offered.map(|action| {
        let on = on.clone();
        let id = id.clone();
        Button::new(SharedString::from(format!("agent-row-{id}-act")), action.label.clone()).size(ButtonSize::Small).on_click(move |_, window, cx| on(Pressed::Act(id.clone(), action.clone()), window, cx))
    }))
    .into_any_element()
}

/// One agent's row: its mark, its name, and its end; under it, its sign-in while that's open, or
/// what went wrong.
fn agent_row(row: &AgentRow, shown: &mut Shown, on: &OnPress, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let open = shown.under.as_ref().is_some_and(|(id, _)| *id == row.id);
    let under = if open { shown.under.take().map(|(_, under)| under) } else { None };
    let problem = shown.problems.get(&row.id).cloned();
    let selector = format!("agent-row-{}", row.id);
    let id = row.id.clone();
    // (Under the name: past the mark and the gap.)
    let indent = px(MARK) + space::S3 + space::S4;
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .px(space::S4)
                .min_h(px(44.))
                .py(space::S1_5)
                .child(mark(row, cx))
                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(row.name.clone()))
                .child(row_end(row, shown, open, on, cx)),
        )
        .children(under.map(|under| div().ml(indent).mr(space::S4).mb(space::S3).p(space::S3).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(under)))
        .children(problem.map(|why| div().ml(indent).mr(space::S4).mb(space::S3).child(kuvo_ui::Notice::said(format!("agent-row-{id}-problem"), kuvo_ui::Tone::Error, why))))
        .into_any_element()
}

/// The ready rows' toggle, in the list: "4 more ready", its chevron saying whether they're shown.
fn fold_row(words: &str, open: bool, on: &OnPress, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let on = on.clone();
    div()
        .id("agent-rows-more")
        .debug_selector(|| "agent-rows-more".into())
        .flex()
        .items_center()
        .gap(space::S1_5)
        .pl(px(MARK) + space::S3 + space::S4)
        .pr(space::S4)
        .min_h(px(36.))
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .cursor_pointer()
        .hover(|s| s.bg(c.hover))
        .child(words.to_owned())
        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::XSmall).color(c.text_faint))
        .on_click(move |_, window, cx| on(Pressed::ReadyFold, window, cx))
        .into_any_element()
}

/// The quiet disclosure the agents to install are behind: "Install more agents (4)".
fn disclosure(words: &str, open: bool, on: &OnPress, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let on = on.clone();
    div()
        .flex()
        .flex_none()
        .child(
            div()
                .id("agent-rows-install")
                .debug_selector(|| "agent-rows-install-fold".into())
                .flex()
                .items_center()
                .gap(space::S1_5)
                .px(space::S1)
                .py(space::S0_5)
                .rounded(radius::NAV)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(c.text))
                .child(words.to_owned())
                .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::XSmall).color(c.text_faint))
                .on_click(move |_, window, cx| on(Pressed::InstallFold, window, cx)),
        )
        .into_any_element()
}
