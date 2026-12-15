//! A stack shares the card's current page, drafts and answer actions.
use super::*;

impl AskCard {
    pub(super) fn stacked(&self) -> bool {
        self.place.count() > 1 && self.asks.iter().all(|ask| matches!(ask, Ask::Question(_)))
    }

    pub(super) fn collapsed(&self) -> bool {
        self.stacked() && !self.expanded
    }

    pub(super) fn preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = self.shown_question().map(|q| q.question.clone()).unwrap_or_default();
        let position = self.shown().and_then(Ask::of).filter(|_| self.as_told)
            .map(str::to_owned).or_else(|| self.place.words()).unwrap_or_default();
        let c = cx.theme().colors.clone();
        let row = TextRow::truncated("ask-stack", text)
            .debug_selector(self.named("ask-stack"))
            .leading(kuvo_ui::Disclosure::new(false).nav())
            .trailing(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(position))
            .into_div(cx)
            .p(space::S2)
            .cursor_pointer()
            .hover(move |style| style.bg(c.hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.expanded = true;
                this.quiet_since = Some(cx.background_executor().now());
                cx.notify();
            }));
        kuvo_ui::Card::new().flush().child(row).into_any_element()
    }

    pub(super) fn collapse(&self, cx: &mut Context<Self>) -> AnyElement {
        let selector = self.named("ask-collapse");
        div().debug_selector(move || selector)
            .child(Button::icon_only("ask-collapse", IconName::ChevronUp, "Collapse Questions")
                .size(ButtonSize::Small)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.expanded = false;
                    cx.notify();
                })))
            .into_any_element()
    }
}
