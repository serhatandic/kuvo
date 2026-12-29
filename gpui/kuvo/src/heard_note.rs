//! "How did you hear about Kuvo?" (#7306): a small card in the window's corner, once, after an
//! account's first purchase, in the window that made it. The account service says whether it may be
//! asked (`askHeard` on the paid checkout) and counts the answers as totals alone; the box sends one
//! on, and tries again by itself where it can't. Left alone or closed, nothing is sent.
//!
//! It comes a moment after what was bought is on screen and goes with that page, or by itself: its
//! time runs only while the window is in front, nothing else is in the corner, the pointer isn't
//! over it and nobody types in it. (When it shows, and what ends it: `workspace/heard.rs`.)

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Task, Window, div, px};
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::theme::space;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, Raised as _, StyledType, TextField, TextInput, TypeSize};

/// What was just bought, now on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bought {
    /// The checkout that's asked about.
    pub checkout: String,
    /// The sandbox whose page is shown (none: the licence, in Kuvo Account).
    pub sandbox: Option<String>,
}

/// How long what was bought is on screen before it's asked.
const AFTER: Duration = Duration::from_secs(2);
/// How long it's there where nobody answers.
const ASKS: Duration = Duration::from_secs(60);
/// How long the thanks are.
const THANKS: Duration = Duration::from_secs(3);
pub(crate) const TICK: Duration = Duration::from_millis(500);
/// The most characters of someone's own words that are kept.
pub(crate) const MOST: usize = 60;

/// The answers as the account service counts them, in fixed rows.
const ROWS: &[&[(&str, &str)]] = &[
    &[("assistant", "ChatGPT or another AI assistant")],
    &[("search", "Google or another search"), ("x", "X")],
    &[("youtube", "YouTube"), ("github", "GitHub"), ("friend", "A friend or colleague")],
];
/// Somewhere else, said in their own words or not.
pub(crate) const OTHER: &str = "other";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// What was bought has only just come on screen.
    Waiting,
    Asking,
    /// "Somewhere else…" is a field to say where.
    Typing,
    Answered { answer: &'static str, words: Option<String> },
}

pub(crate) struct HeardNote {
    pub bought: Bought,
    pub stage: Stage,
    pub field: Entity<TextField>,
    pub hovered: bool,
    pub left: Duration,
    /// Counts its time and looks whether its page is still there.
    pub _clock: Task<()>,
}

impl HeardNote {
    pub fn new(bought: Bought, field: Entity<TextField>, clock: Task<()>) -> Self {
        Self { bought, stage: Stage::Waiting, field, hovered: false, left: AFTER, _clock: clock }
    }

    pub fn turn(&mut self, stage: Stage) {
        self.left = match stage {
            Stage::Waiting => AFTER,
            Stage::Asking | Stage::Typing => ASKS,
            Stage::Answered { .. } => THANKS,
        };
        self.stage = stage;
    }
}

/// What someone does with the card.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Act {
    Answer(&'static str),
    /// "Somewhere else…".
    Elsewhere,
    Send,
    Close,
    Hover(bool),
}

/// The card in the corner (none: not asked yet).
pub(crate) fn card(note: &HeardNote, act: impl Fn(Act, &mut Window, &mut App) + 'static, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    let act = Rc::new(act);
    let does = |what: Act| {
        let act = act.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(what, window, cx)
    };
    let picked = match &note.stage {
        Stage::Waiting => return None,
        Stage::Answered { answer, words } => Some((*answer, words.clone())),
        Stage::Asking | Stage::Typing => None,
    };
    let answer = |answer: &'static str, label: String, what: Act| {
        let on = picked.as_ref().is_some_and(|(picked, _)| *picked == answer);
        Button::new(gpui::SharedString::from(format!("heard-{answer}")), label)
            .outlined()
            .size(ButtonSize::Row)
            .label_size(TypeSize::Small)
            .regular()
            .label_max_w(px(260.))
            .when(on, |button| button.selected(true))
            .when(picked.is_some() && !on, |button| button.disabled(true))
            .when(picked.is_none(), |button| button.on_click(does(what)))
    };
    let row = || div().flex().items_center().gap(space::S1_5);
    let last = match &note.stage {
        Stage::Typing => row().child(
            div().flex_1().min_w_0().child(TextInput::new(&note.field).trailing(Button::new("heard-send", "Send").primary().size(ButtonSize::Small).on_click(does(Act::Send)))),
        ),
        Stage::Answered { answer: OTHER, words: Some(words) } => row().child(answer(OTHER, words.clone(), Act::Elsewhere)),
        _ => row().child(answer(OTHER, "Somewhere else…".into(), Act::Elsewhere)),
    };
    let line = match &note.stage {
        Stage::Answered { .. } => row().debug_selector(|| "heard-thanks".into()).child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success)).child("Thanks for telling us."),
        Stage::Typing => row().child("Kept without your name or account."),
        _ => row().child("Optional. We only count the answers."),
    };
    let hover = act.clone();
    let card = div()
        .id("heard-note")
        .debug_selector(|| "heard-note".into())
        .occlude()
        .on_hover(move |hovered, window, cx| hover(Act::Hover(*hovered), window, cx))
        .w(px(320.))
        .flex()
        .flex_col()
        .gap(space::S1)
        .popover_content(cx)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(div().pt(space::S1).text_ui(TypeSize::Body).medium().text_color(c.text).child("How did you hear about Kuvo?"))
                .child(Button::icon_only("heard-close", IconName::Close, "Close").size(ButtonSize::Small).on_click(does(Act::Close))),
        )
        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
        .child(
            div()
                .pt(space::S2)
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .children(ROWS.iter().map(|answers| row().children(answers.iter().map(|(id, label)| answer(id, (*label).to_owned(), Act::Answer(id))))))
                // (As high as its field: nothing moves as it opens.)
                .child(last.h(px(32.))),
        )
        .animate_in(Direction::FromBottom, true);
    Some(div().absolute().bottom(space::S4).right(space::S4).child(card).into_any_element())
}
