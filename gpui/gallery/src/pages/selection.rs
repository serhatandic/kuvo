//! Selecting text in a conversation: a short exchange, with a selection across a paragraph, in a
//! code block, across two messages, and one set aside while another field has the keyboard. Each
//! can be dragged in, double and triple clicked, and copied with ⌘C.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, px, relative,
};
use kuvo_ui::{
    ActiveTheme, StyledType, TypeSize,
    markdown::{self, Markdown, Selectable},
    selection::{self, Lead, SelectableText, SelectionArea, SelectionState, Unit},
    theme::{radius, space},
};

use crate::{Gallery, page as frame, section};

const ASKED: &str = "The sign-up form clears everything when the email is taken. Can you look?";

const REPLY: &str = "Found it. When the server answers **409**, the error path calls `reset()` before it shows the message:\n\n```ts\n} catch (error) {\n  reset();\n  setError(error.message);\n}\n```\n\nMoving `reset()` into the success path keeps what was typed.";

/// The exchange's text, as copying sees it.
fn units() -> Vec<(SharedString, Vec<Unit>)> {
    let mut reply = markdown::units(REPLY, &[0]);
    reply.extend(kuvo_ui::Notice::units(&[1], "Stopped", "The connection was lost."));
    vec![("asked".into(), vec![Unit::new(&[0], ASKED, Lead::Paragraph)]), ("reply".into(), reply)]
}

/// One exchange with its own selection.
pub struct Demo {
    state: SelectionState,
    focus: FocusHandle,
    in_use: bool,
}

impl Demo {
    fn new(from: &str, to: &str, in_use: bool, cx: &mut Context<Self>) -> Self {
        let state = SelectionState::new();
        state.set_rows(["asked", "reply"]);
        state.select_text(&units(), from, to);
        if !in_use {
            let id = selection::UnitId::new("asked", &[0]);
            let at = ASKED.find("email").unwrap();
            state.highlight_matches([(id.clone(), vec![at..at + "email".len()])].into());
            state.activate_match(selection::Spot::new(id, at));
        }
        Self { state, focus: cx.focus_handle(), in_use }
    }
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let state = self.state.clone();
        let asked = div().flex().justify_end().child(
            div()
                .max_w(relative(0.82))
                .px(space::S4)
                .py(px(10.))
                .rounded(radius::CARD)
                .bg(c.sunken)
                .text_ui(TypeSize::Body)
                .text_color(c.text)
                .child(SelectableText::new("asked", ASKED).selectable(Some((state.clone(), selection::UnitId::new("asked", &[0]))))),
        );
        let reply = Markdown::new("reply", REPLY).selectable(Selectable::new(state.clone(), "reply", &[0]));
        let stopped = kuvo_ui::Notice::inline("stopped", kuvo_ui::Tone::Error, "Stopped")
            .detail("The connection was lost.").selectable(Selectable::new(state.clone(), "reply", &[1]));
        let column = div().flex().flex_col().gap(space::S5).p(space::S4).child(asked).child(reply).child(stopped);
        div()
            .key_context(selection::CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &selection::Copy, _, cx| {
                let order = this.state.order();
                if let Some((start, end)) = this.state.range() {
                    selection::copy_to_clipboard(selection::copy_text(&order, units(), &start, &end), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &selection::SelectAll, _, cx| {
                this.state.select_all("asked", "reply");
                cx.notify();
            }))
            .child(SelectionArea::new(state, self.focus.clone(), column).shown_in_use(self.in_use))
    }
}

pub struct Demos {
    paragraph: Entity<Demo>,
    code: Entity<Demo>,
    across: Entity<Demo>,
    aside: Entity<Demo>,
}

impl Demos {
    pub fn new(cx: &mut Context<Gallery>) -> Self {
        Self {
            paragraph: cx.new(|cx| Demo::new("the error path", "the message", true, cx)),
            code: cx.new(|cx| Demo::new("reset();", "error.message", true, cx)),
            across: cx.new(|cx| Demo::new("when the email", "Found it. When the server", true, cx)),
            aside: cx.new(|cx| Demo::new("Moving", "success path", false, cx)),
        }
    }
}

pub fn page(demos: &Demos, _window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let pane = |title: &'static str, demo: &Entity<Demo>| {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(space::S2)
            .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(title))
            .child(div().id(title).rounded(radius::CARD).bg(c.surface).border_1().border_color(c.border).child(demo.clone()))
    };
    frame(
        "Selecting text",
        "Drag across any messages, double-click a word, triple-click a line, shift-click to extend; ⌘A takes the message, again the conversation; ⌘C copies plain text.",
        vec![
            section(
                "Selected, while the conversation has the keyboard",
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S5)
                    .child(div().flex().gap(space::S5).child(pane("Across a paragraph", &demos.paragraph)).child(pane("Inside a code block", &demos.code)))
                    .child(div().flex().gap(space::S5).child(pane("Across two messages", &demos.across)).child(pane("Find highlights a match beside the selection", &demos.aside))),
                cx,
            ),
            section("Files named in words sent (`name_chip`): as the composer drew them", named_sent(cx), cx),
        ],
        cx,
    )
}

/// Words sent with two pictures, each named before what was said of it: " name " drawn for
/// "[name]", in the accent on the composer's pill.
const NAMED: &str = "[Pasted Image 2026-12-12 at 10.25.36.png] this warning doesn't help\n[Pasted Image 2026-12-12 at 10.25.54.png] B is better, but too crowded";

fn named_sent(cx: &mut Context<Gallery>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let names = [0..41, 68..109];
    let mut drawn = NAMED.to_owned();
    let mut runs = markdown::plain_runs(NAMED, c.text);
    let mut chips = Vec::new();
    for (n, name) in names.into_iter().enumerate() {
        drawn.replace_range(name.start..name.start + 1, " ");
        drawn.replace_range(name.end - 1..name.end, " ");
        let words = name.start + 1..name.end - 1;
        runs = markdown::recolor(runs, words.clone(), c.accent);
        chips.push((words, selection::name_chip(format!("gallery-name-{n}"))));
    }
    div()
        .flex()
        .justify_end()
        .child(
            div()
                .max_w(px(520.))
                .px(space::S4)
                .py(px(10.))
                .rounded(radius::CARD)
                .bg(c.sunken)
                .text_ui(TypeSize::Body)
                .text_color(c.text)
                .child(SelectableText::new("named-sent", drawn).runs(runs).items(chips)),
        )
        .into_any_element()
}
