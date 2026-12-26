//! The page an ask is about, opened beside the chat: a step only the person can do there comes
//! first, and what the card asks of them once it's open.
use super::*;

type ShowPage = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;
type ShowsPage = Rc<dyn Fn(&str, &App) -> bool>;

/// How the side panel shows a page for an ask, and whether it does now.
#[derive(Clone)]
pub struct Pages {
    show: ShowPage,
    shows: ShowsPage,
}

impl AskCard {
    /// `show` opens a page (the first argument) for an ask (the second).
    pub fn pages(&mut self, show: impl Fn(&str, &str, &mut Window, &mut App) + 'static, shows: impl Fn(&str, &App) -> bool + 'static) {
        self.pages = Some(Pages { show: Rc::new(show), shows: Rc::new(shows) });
    }

    /// The page of the ask shown, where it can be opened from here.
    fn page(&self) -> Option<(&Pages, String)> {
        Some((self.pages.as_ref()?, self.shown()?.shown().page?))
    }

    /// Whether what it asks is done on a page the person hasn't gone to yet.
    pub(super) fn page_first(&self, cx: &App) -> bool {
        matches!(self.shown(), Some(Ask::Permission(_)))
            && self.went.as_deref() != self.place.shown()
            && self.page().is_some_and(|(pages, page)| !(pages.shows)(&page, cx))
    }

    /// Opens the page of the ask shown, as its button does.
    pub fn open_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((pages, page)) = self.page().map(|(pages, page)| (pages.clone(), page)).filter(|_| !self.still()) else { return };
        let Some(ask) = self.place.shown().map(str::to_owned) else { return };
        (pages.show)(&page, &ask, window, cx);
        self.went = Some(ask);
        cx.notify();
    }

    pub(super) fn page_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        self.page()?;
        let presentation = self.presentation;
        Some(self.button("ask-page", "Open Page").disabled(self.still()).on_click(cx.listener(move |this, _, window, cx| {
            if this.presentation == presentation { this.open_page(window, cx); }
        })))
    }
}
