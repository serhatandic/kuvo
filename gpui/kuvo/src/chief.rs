//! What Chief's conversation shows around its messages, all as its box says it (`primaryGuide` in
//! `kuvo/bots`, PROTOCOL.md "Chief"): its greeting as a message of its own, its face and name over
//! it, and the getting-started checklist right under it (a step to do a click away, one under way
//! turning, Dismiss putting it away for good); before any coding agent is signed in, the sign-in
//! in the composer's place (an agent's button opens its Settings › Accounts sign-in); once one is,
//! a few quiet starters over the composer until you've written. The app decides nothing here but
//! how it's drawn.

use std::rc::Rc;

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::areas::Look;
use kuvo_box::bots::{Checklist, Guide, GuideSignIn, StepState};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Card, IconName, IconSize, StyledType, TypeSize,
    small::check_mark,
    theme::space,
};

use crate::checklist;

/// How far Chief's words sit in from its face, so they line up under its name (as a group chat's).
const INDENT: f32 = 34.;
/// The checklist's widest: its steps' words close to their marks.
const CHECKLIST_WIDTH: f32 = 440.;

/// What's asked of the window from around Chief's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Sign in to this agent, by its Settings › Accounts row.
    SignIn { account: String, name: String },
    /// Settings › Accounts, for the agents not offered here.
    MoreAgents,
    /// Send this starter to Chief.
    Starter(String),
    /// Go where a checklist step is done (its `opens`).
    Open(String),
    /// The checklist put away for good.
    Dismiss,
}

pub type OnAct = Rc<dyn Fn(Act, &mut Window, &mut App)>;

/// Chief and its guide, as its conversation draws them.
#[derive(Clone)]
pub struct Shown {
    pub bot: String,
    pub name: String,
    pub look: Option<Look>,
    pub guide: Guide,
    pub on_act: OnAct,
}

impl Shown {
    /// The checklist to draw, where there's one with anything in it.
    pub fn checklist(&self) -> Option<&Checklist> {
        self.guide.checklist.as_ref().filter(|checklist| !checklist.items.is_empty())
    }

    /// Before any coding agent is signed in on Chief's computer: nothing can be written yet.
    pub fn signing_in(&self) -> bool {
        self.guide.sign_in.is_some()
    }
}

/// Chief's greeting, its first message: its face and name over its words (`body`), and the
/// checklist right under them.
pub fn greeting(shown: &Shown, body: AnyElement, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let face = crate::groups::chat::face(&shown.bot, shown.look.as_ref(), px(24.));
    let head = div()
        .debug_selector(|| "chief-greeting-head".into())
        .flex()
        .items_center()
        .gap(space::S2)
        .h(px(24.))
        .child(face)
        .child(div().flex_none().text_ui(TypeSize::Small).medium().text_color(c.text).child(shown.name.clone()));
    div()
        .debug_selector(|| "chief-greeting".into())
        .flex()
        .flex_col()
        .gap(space::S1_5)
        .child(head)
        .child(div().pl(px(INDENT)).child(body))
        .children(shown.checklist().map(|said| div().pl(px(INDENT)).pt(space::S2).child(self::checklist(said, &shown.on_act, cx))))
        .into_any_element()
}

/// The getting-started checklist, as a part of the conversation: its title (softened to "Ready to
/// go" once the steps the setup needs are done) and a quiet ×; each step with its mark, those to
/// do a click away. Everything done: one quiet line.
pub fn checklist(said: &Checklist, on_act: &OnAct, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let dismiss = {
        let on_act = on_act.clone();
        Button::icon_only("chief-checklist-dismiss", IconName::Close, "Dismiss")
            .ghost()
            .quiet()
            .size(ButtonSize::Small)
            .icon_size(IconSize::Nav)
            .tooltip("Dismiss")
            .on_click(move |_, window, cx| on_act(Act::Dismiss, window, cx))
    };
    let dismiss = div().flex_none().debug_selector(|| "chief-checklist-dismiss".into()).child(dismiss);
    if said.complete {
        return div()
            .debug_selector(|| "chief-checklist-complete".into())
            .flex()
            .items_center()
            .gap(space::S2)
            .h(px(28.))
            .child(div().w(px(16.)).flex().justify_center().child(check_mark(true, px(14.), c.text_faint, c.surface)))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(said.title.clone()))
            .child(dismiss)
            .into_any_element();
    }
    let items: Vec<checklist::Item> = said.items.iter().map(|item| checklist::Item {
        words: item.title.clone(),
        state: match item.state {
            StepState::ToDo => checklist::State::ToDo,
            StepState::UnderWay => checklist::State::UnderWay,
            StepState::Done => checklist::State::Done,
        },
        aside: item.optional.then(|| "Optional".to_owned()),
    }).collect();
    let opens = |n: usize| -> Option<checklist::Opens> {
        let opens = said.items.get(n)?.opens.clone();
        // (One a newer box names: nowhere this app knows.)
        matches!(opens.as_str(), "accounts" | "session" | "computer" | "bot").then(|| {
            let on_act = on_act.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| on_act(Act::Open(opens.clone()), window, cx)) as checklist::Opens
        })
    };
    let title = said.title.clone();
    let header = div()
        .flex()
        .items_center()
        .gap(space::S2)
        .h(px(36.))
        .pl(space::S4)
        .pr(space::S2)
        .child({
            let selector = format!("chief-checklist-title-{title}");
            div().debug_selector(move || selector).flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium()
                .text_color(if said.ready { c.text_muted } else { c.text }).child(title)
        })
        .child(dismiss);
    let steps = div().flex().flex_col().p(space::S2).children(checklist::rows("chief-checklist", &items, opens, cx));
    Card::new()
        .selector("chief-checklist")
        .flush_with_inset(space::S4)
        .w_full()
        .max_w(px(CHECKLIST_WIDTH))
        .child(header)
        .child(steps)
        .into_any_element()
}

/// In the composer's place before any coding agent is signed in: the box's words, a button for
/// each agent it offers (each the same way: none is put first), and the way to the rest.
pub fn sign_in(said: &GuideSignIn, on_act: &OnAct, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mut buttons: Vec<AnyElement> = said.agents.iter().enumerate().map(|(ix, agent)| {
        let (on_act, act) = (on_act.clone(), Act::SignIn { account: agent.account.clone(), name: agent.name.clone() });
        let selector = format!("chief-sign-in-{}", agent.account);
        let button = Button::new(SharedString::from(format!("chief-sign-in-{ix}")), agent.name.clone())
            .size(ButtonSize::Small)
            .on_click(move |_, window, cx| on_act(act.clone(), window, cx));
        div().debug_selector(move || selector).child(button).into_any_element()
    }).collect();
    if let Some(more) = &said.more {
        let on_act = on_act.clone();
        buttons.push(div().debug_selector(|| "chief-more-agents".into()).child(
            Button::new("chief-more-agents", more.clone()).ghost().quiet().size(ButtonSize::Small)
                .on_click(move |_, window, cx| on_act(Act::MoreAgents, window, cx)),
        ).into_any_element());
    }
    Card::new()
        .selector("chief-sign-in")
        .dense()
        .w_full()
        .child(
            div().flex().flex_col().gap(space::S3)
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(said.words.clone()))
                .child(div().flex().flex_wrap().items_center().gap(space::S2).children(buttons)),
        )
        .into_any_element()
}

/// Over the composer once Chief can answer, until you've written: what a new user might ask.
pub fn starters(starters: &[String], on_act: &OnAct) -> AnyElement {
    div()
        .debug_selector(|| "chief-starters".into())
        .flex()
        .flex_wrap()
        .gap(space::S2)
        .pb(space::S2)
        .children(starters.iter().enumerate().map(|(ix, words)| {
            let (on_act, act) = (on_act.clone(), Act::Starter(words.clone()));
            let selector = format!("chief-starter-{words}");
            div().debug_selector(move || selector).child(
                Button::new(SharedString::from(format!("chief-starter-{ix}")), words.clone())
                    .size(ButtonSize::Small)
                    .pill()
                    .quiet()
                    .on_click(move |_, window, cx| on_act(act.clone(), window, cx)),
            )
        }))
        .when(starters.is_empty(), |d| d.hidden())
        .into_any_element()
}
