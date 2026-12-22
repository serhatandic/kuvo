//! [`AnswerLine`]: what came of a press, said where it was made: one line under the field it's
//! about ([`crate::TextInput::line`]) or over a dialog's buttons ([`crate::Modal::footer_top`]).
//!
//! It keeps its height with nothing to say, so nothing moves when it speaks, when it says
//! something else or when it's quiet again. Its words are always in the text's own colours; only
//! its mark has a tone: a grey clock for a wait that ends by itself, an amber triangle for what
//! failed and can be pressed again, a red one (with the field's red edge) only where what was
//! typed has to change.

use gpui::{App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div};

use crate::{
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme as _, StyledType as _, TypeSize, space},
};

/// What an [`AnswerLine`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerKind {
    /// What to type, before anything was pressed.
    Hint,
    /// It takes longer than expected: the pressed button turns, so there's no mark.
    Busy,
    /// It goes on by itself, at the time it says.
    Waiting,
    /// It didn't work, and pressing again may.
    Failed,
    /// What was typed has to change.
    Wrong,
}

impl AnswerKind {
    fn id(self) -> &'static str {
        match self {
            Self::Hint => "hint",
            Self::Busy => "busy",
            Self::Waiting => "waiting",
            Self::Failed => "failed",
            Self::Wrong => "wrong",
        }
    }
}

/// One held line saying what came of a press.
#[derive(IntoElement)]
pub struct AnswerLine {
    id: SharedString,
    said: Option<(AnswerKind, SharedString)>,
}

impl AnswerLine {
    /// A line found by tests as `id`, and what it says as `{id}-{kind}` (`{id}-waiting`).
    pub fn new(id: impl Into<SharedString>, kind: AnswerKind, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), said: Some((kind, words.into())) }
    }

    /// Its room, with nothing to say yet.
    pub fn blank(id: impl Into<SharedString>) -> Self {
        Self { id: id.into(), said: None }
    }

    /// Whether what was typed has to change, for the field's red edge.
    pub(crate) fn is_wrong(&self) -> bool {
        matches!(self.said, Some((AnswerKind::Wrong, _)))
    }
}

impl RenderOnce for AnswerLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let line = TypeSize::Small.line_height();
        let id = self.id;
        let row = div().debug_selector({
            let id = id.clone();
            move || id.to_string()
        });
        let row = row.w_full().min_h(line).flex().items_start().gap(space::S1_5).text_ui(TypeSize::Small);
        let Some((kind, words)) = self.said else { return row };
        let (mark, words_color) = match kind {
            AnswerKind::Hint | AnswerKind::Busy => (None, c.text_muted),
            AnswerKind::Waiting => (Some((IconName::Clock, c.icon)), c.text),
            AnswerKind::Failed => (Some((IconName::Warning, c.warning)), c.text),
            AnswerKind::Wrong => (Some((IconName::Warning, c.danger)), c.text),
        };
        row.children(mark.map(|(icon, tone)| div().flex_none().h(line).flex().items_center().child(Icon::new(icon).size(IconSize::SMALL).color(tone))))
            .child(div().debug_selector(move || format!("{id}-{}", kind.id())).flex_1().min_w_0().text_color(words_color).child(words))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, px, size};

    use super::*;
    use crate::theme::{Appearance, Theme};

    struct Said(Option<AnswerKind>);

    impl Render for Said {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w_full().child(match self.0 {
                Some(kind) => AnswerLine::new("answer", kind, "GitHub takes no more requests until 14:32."),
                None => AnswerLine::blank("answer"),
            })
        }
    }

    #[gpui::test]
    fn the_line_keeps_its_height_whatever_it_says(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (said, cx) = cx.add_window_view(|_, _| Said(None));
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        let blank = cx.debug_bounds("answer").expect("its room");
        for kind in [AnswerKind::Hint, AnswerKind::Busy, AnswerKind::Waiting, AnswerKind::Failed, AnswerKind::Wrong] {
            said.update(cx, |said, cx| {
                said.0 = Some(kind);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("answer"), Some(blank), "{kind:?}");
        }
        assert!(cx.debug_bounds("answer-wrong").is_some() && cx.debug_bounds("answer-hint").is_none());
    }
}
