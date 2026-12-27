//! What Chief's conversation shows in its composer's place while he has nothing to think with, as
//! his box says it (`primaryGuide` in `kuvo/bots`, PROTOCOL.md "Chief"): the sign-in, and beside it
//! a model that needs no account, where there's one. As soon as one of them is on its way the
//! composer is back, and what's sent waits for it. The app decides nothing here but how it's drawn.

use std::rc::Rc;

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_box::bots::{FreeModel, FreeState, Guide};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, StyledType, TypeSize, theme::space};

/// What's asked of the window from around Chief's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Sign in to an agent: on this computer, or on the one Chief lives on, by its key.
    SignIn { computer: Option<String> },
    /// Chief on a model that needs no account (`learns`: also on one that may learn from what's
    /// sent).
    FreeModel { learns: bool },
}

pub type OnAct = Rc<dyn Fn(Act, &mut Window, &mut App)>;

/// Chief's guide, as its conversation draws it.
#[derive(Clone)]
pub struct Shown {
    pub guide: Guide,
    pub on_act: OnAct,
}

impl Shown {
    /// Nothing answers here, and nothing that will is on its way: nothing can be written yet.
    pub fn signing_in(&self) -> bool {
        self.guide.sign_in.is_some() && self.guide.comes.is_none()
    }
}

/// The button a free model is asked for with, and what it asks: none while none is offered.
pub fn free_button(free: &FreeModel) -> Option<(SharedString, Act)> {
    let learns = match free.state {
        FreeState::Offered | FreeState::Failed => false,
        FreeState::Learns => true,
        FreeState::Coming | FreeState::None | FreeState::Given => return None,
    };
    Some((free.label.clone()?.into(), Act::FreeModel { learns }))
}

/// In the composer's place while [`Shown::signing_in`]: what he needs, or how it went with the free
/// model he was to have, and the ways to give him one.
pub fn sign_in(shown: &Shown, cx: &App) -> Option<AnyElement> {
    let said = shown.guide.sign_in.as_ref().filter(|_| shown.signing_in())?;
    let c = &cx.theme().colors;
    // (Where he lives on another computer, only that one's sign-in helps.)
    let free = shown.guide.free.as_ref().filter(|_| said.computer.is_none());
    let words = free.filter(|free| free.state != FreeState::Offered).and_then(|free| free.words.clone()).unwrap_or_else(|| said.words.clone());
    let button = |id: &'static str, label: SharedString, act: Act| {
        let on_act = shown.on_act.clone();
        Button::new(id, label).size(ButtonSize::Medium).on_click(move |_, window, cx| on_act(act.clone(), window, cx))
    };
    let free = free.and_then(free_button).map(|(label, act)| div().debug_selector(|| "chief-free-model".into()).child(button("chief-free-model", label, act).ghost()));
    let sign_in = button("chief-sign-in", "Sign In".into(), Act::SignIn { computer: said.computer.clone() }).primary();
    Some(
        div()
            .debug_selector(|| "chief-needs-agent".into())
            .w_full()
            .min_h(px(58.))
            .pl(px(18.))
            .pr(space::S3)
            .py(px(10.))
            .rounded(px(16.))
            .border_1()
            .border_color(c.border_strong)
            .bg(c.surface)
            .flex()
            .items_center()
            .gap(space::S1_5)
            .child(div().flex_1().min_w_0().text_ui(TypeSize::Body).text_color(c.text).child(words))
            .children(free)
            .child(div().debug_selector(|| "chief-sign-in".into()).flex_none().child(sign_in))
            .into_any_element(),
    )
}
