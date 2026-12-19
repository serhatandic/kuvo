//! A stack shares the card's current page, drafts and answer actions.
use super::*;

impl AskCard {
    // Never fold a permission or a private input along with questions.
    pub(super) fn can_fold(&self) -> bool {
        self.is_asking() && self.asks.iter().all(|ask| matches!(ask, Ask::Question(_)))
    }

    pub(super) fn collapsed(&self) -> bool {
        self.can_fold() && !self.expanded.unwrap_or(self.place.count() == 1)
    }

    pub fn fold_questions(&mut self, cx: &mut Context<Self>) {
        if self.can_fold() {
            self.expanded = Some(false);
            cx.notify();
        }
    }

    pub(super) fn preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let count: usize = self.asks.iter().map(|ask| match ask {
            Ask::Question(form) => form.questions.len(),
            _ => 0,
        }).sum();
        let label = if count == 1 { "1 question".to_owned() } else { format!("{count} questions") };
        div().flex().child(
            Button::new(SharedString::from(self.named("ask-stack")), label)
                .size(ButtonSize::Small)
                .outlined()
                .pill()
                // (Folded: its ⌄ after its words, as every fold's; the open card's ⌃ folds it.)
                .icon_after(IconName::ChevronDown)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.expanded = Some(true);
                    this.quiet_since = Some(cx.background_executor().now());
                    window.focus(&this.focus, cx);
                    cx.notify();
                })),
        ).into_any_element()
    }

    pub(super) fn collapse(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::icon_only(SharedString::from(self.named("ask-collapse")), IconName::ChevronUp, "Collapse Questions")
            .size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.fold_questions(cx)))
            .into_any_element()
    }
}
