//! [`PageLine`]: the one line under a page's title. At rest it says what the page is for; when
//! something on the page is late or couldn't be read, it says that in the same place. It's always
//! there and always one height, so the page under it never moves.

use gpui::{App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div};

use crate::{
    button::{Button, ButtonSize},
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme as _, StyledType as _, TypeSize, space},
};

type OnRetry = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The line under a page's title.
#[derive(IntoElement)]
pub struct PageLine {
    id: SharedString,
    subtitle: SharedString,
    late: Option<SharedString>,
    retry: Option<(SharedString, bool, OnRetry)>,
}

impl PageLine {
    /// Found by tests as `id`; `subtitle` is what the page is for (none: its room is kept).
    pub fn new(id: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> Self {
        Self { id: id.into(), subtitle: subtitle.into(), late: None, retry: None }
    }

    /// In the subtitle's place, found as `{id}-late`: who isn't answering and what that means for
    /// what's shown, in about 80 characters ("studio-mini is offline. This is from 10:42.").
    pub fn late(mut self, words: Option<impl Into<SharedString>>) -> Self {
        self.late = words.map(Into::into).filter(|words: &SharedString| !words.is_empty());
        self
    }

    /// Try Again after what's late, found as `{id}-retry`: only where trying now could help. It
    /// turns in its place while `trying`.
    pub fn on_retry(mut self, label: impl Into<SharedString>, trying: bool, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.retry = Some((label.into(), trying, Box::new(handler)));
        self
    }
}

impl RenderOnce for PageLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let line = div().debug_selector(move || selector).w_full().h(ButtonSize::Small.height()).flex().items_center().gap(space::S1_5).text_ui(TypeSize::Body);
        let Some(late) = self.late else {
            return line.text_color(c.text_muted).child(div().min_w_0().truncate().child(self.subtitle));
        };
        let words = format!("{}-late", self.id);
        line.text_color(c.text)
            .child(Icon::new(IconName::Clock).size(IconSize::SMALL).color(c.icon))
            .child(div().debug_selector(move || words).min_w_0().truncate().child(late))
            .children(self.retry.map(|(label, trying, handler)| {
                Button::new(SharedString::from(format!("{}-retry", self.id)), label).size(ButtonSize::Small).in_place().loading(trying).on_click(handler)
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, px, size};

    use super::*;
    use crate::theme::{Appearance, Theme};

    /// Whether something's late, and whether Try Again is under way.
    struct Page(Option<bool>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let line = PageLine::new("line", "What your agents know how to do.");
            div().w_full().child(match self.0 {
                Some(trying) => line.late(Some("studio-mini is offline. What’s here is from 10:42.")).on_retry("Try Again", trying, |_, _, _| {}),
                None => line,
            })
        }
    }

    #[gpui::test]
    fn what_is_late_takes_the_subtitles_place_and_nothing_moves(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (page, cx) = cx.add_window_view(|_, _| Page(None));
        cx.simulate_resize(size(px(800.), px(200.)));
        cx.run_until_parked();
        let rest = cx.debug_bounds("line").expect("the line");
        assert!(cx.debug_bounds("line-late").is_none() && cx.debug_bounds("line-retry").is_none());
        let mut buttons = Vec::new();
        for trying in [false, true] {
            page.update(cx, |page, cx| {
                page.0 = Some(trying);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("line"), Some(rest));
            assert!(cx.debug_bounds("line-late").is_some());
            buttons.push(cx.debug_bounds("line-retry").expect("Try Again"));
        }
        assert_eq!(buttons[0], buttons[1], "it turns in its place");
    }
}
