//! What's said over the messages waiting in a conversation held at its agent's usage limit
//! (#5631), as its box words it: "Usage limit · Claude Code · Max", how it goes on ("Goes on at
//! 15:11 · in 2 h 18 min"), Send All Now, and a note where it waits for you. A view of its own, so
//! that the countdown its box says again each minute draws only this line, not the conversation.

use std::rc::Rc;

use gpui::{App, Context, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, prelude::FluentBuilder as _};
use kuvo_box::queue::{Action, LimitSaid};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TextRow, TypeSize, theme::space};

pub struct LimitHeader {
    said: Option<LimitSaid>,
    /// What its box offers on what waits (Send All Now).
    go: Option<Action>,
    send_all: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl LimitHeader {
    pub fn new(send_all: Rc<dyn Fn(&mut Window, &mut App)>) -> Self {
        Self { said: None, go: None, send_all }
    }

    /// Its box's words now; drawn again only where they changed.
    pub fn set(&mut self, said: Option<LimitSaid>, go: Option<Action>, cx: &mut Context<Self>) {
        if self.said != said || self.go != go {
            self.said = said;
            self.go = go;
            cx.notify();
        }
    }

    /// What it says, as drawn: its line, and its note where it has one.
    pub fn words(&self) -> Option<(String, Option<String>)> {
        let said = self.said.as_ref()?;
        let mut line = said.title.clone();
        if let Some(account) = &said.account {
            line.push_str(&format!(" · {account}"));
        }
        line.push_str(&format!(" — {}", status(said)));
        Some((line, said.note.clone()))
    }
}

/// How it goes on, and how long until then where it says.
fn status(said: &LimitSaid) -> String {
    match &said.countdown {
        Some(countdown) => format!("{} · {countdown}", said.status),
        None => said.status.clone(),
    }
}

impl Render for LimitHeader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let Some(said) = self.said.clone() else { return div().into_any_element() };
        let send_all = self.send_all.clone();
        let go = self.go.clone();
        let status = status(&said);
        let label = TextRow::truncated("queue-limit-label", said.title.clone())
            .text_size(TypeSize::Caption)
            .gap(space::S1_5)
            .leading(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.text_muted))
            .body(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S1)
                    .min_w_0()
                    .child(div().debug_selector(|| "queue-limit-title".into()).min_w_0().truncate().medium().text_color(c.text_muted).child(said.title))
                    .children(said.account.map(|account| {
                        div().debug_selector(|| "queue-limit-account".into()).flex_1().min_w_0().truncate().text_color(c.text_faint).child(format!("· {account}"))
                    })),
            )
            .into_div(cx)
            .flex_1()
            .min_w(space::S10);
        div()
            .debug_selector(|| "queue-limit".into())
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .px(space::S2)
            .py(space::S1)
            .text_ui(TypeSize::Caption)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .min_w_0()
                    .child(
                        // Shorten the account first, then the title. If even the clock and
                        // an ellipsis won't fit beside the time, give the time its own line.
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap_x(space::S1_5)
                            .items_center()
                            .child(label)
                            .child(div().debug_selector(|| "queue-limit-status".into()).min_w_0().text_color(c.text_faint).child(status)),
                    )
                    .children(go.map(|go| div().flex_none().debug_selector(|| "queue-send-all".into()).child(
                        Button::new("queue-send-all", SharedString::from(go.title))
                            .ghost()
                            .size(ButtonSize::Small)
                            .when_some(go.tooltip, |button, tooltip| button.tooltip(tooltip))
                            .on_click(move |_, window, cx| send_all(window, cx)),
                    ))),
            )
            .when_some(said.note, |header, note| header.child(div().debug_selector(|| "queue-limit-note".into()).pl(space::S5).text_color(c.text_faint).child(note)))
            .into_any_element()
    }
}
