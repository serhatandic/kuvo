//! Underline tabs: a page's views along its top (a computer's pages in Settings, the Library's
//! kinds), the chosen one underlined.
//!
//! These are a page's own top-level views, sitting on its rule. The editor-style tabs with a close
//! button and an edge of their own aren't Kuvo's: its conversations are rows in the sidebar.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::theme::{ActiveTheme, StyledType, TypeSize, radius, space};

/// A tab shown by its page preview. The last tile can hold an action instead.
pub fn tab_preview(id: impl Into<SharedString>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let id = id.into();
    let selector = id.to_string();
    let c = &cx.theme().colors;
    let (hover, focus) = (c.border_strong, c.accent);
    div()
        .id(id)
        .debug_selector(move || selector)
        .relative()
        .w_full()
        .aspect_ratio(1.6)
        .flex_none()
        .overflow_hidden()
        .rounded(radius::SMALL)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .cursor_pointer()
        .hover(move |s| s.border_color(hover))
        .focus_visible(move |s| s.border_color(focus))
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One tab: its words, chosen or not, and what a click does. Tests find it by its id.
pub struct Tab {
    id: SharedString,
    label: SharedString,
    selected: bool,
    on_click: Option<ClickHandler>,
}

impl Tab {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), selected: false, on_click: None }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

/// A row of underline tabs on a rule across the page: the chosen one's words in full colour and
/// underlined; the others quieter, full colour on hover. The rows wrap where the page is narrow.
#[derive(IntoElement)]
pub struct UnderlineTabs {
    id: SharedString,
    tabs: Vec<Tab>,
    rule: bool,
}

impl UnderlineTabs {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self { id: id.into(), tabs: Vec::new(), rule: true }
    }

    pub fn tab(mut self, tab: Tab) -> Self {
        self.tabs.push(tab);
        self
    }

    pub fn tabs(mut self, tabs: impl IntoIterator<Item = Tab>) -> Self {
        self.tabs.extend(tabs);
        self
    }

    /// Without a rule of its own: the bar it sits at the foot of draws one.
    pub fn on_rule(mut self) -> Self {
        self.rule = false;
        self
    }
}

impl RenderOnce for UnderlineTabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let selector = self.id.to_string();
        let tabs = self.tabs.into_iter().map(|tab| {
            let selector = tab.id.to_string();
            let chosen = tab.selected;
            let text = c.text;
            div()
                .id(ElementId::Name(tab.id))
                .debug_selector(move || selector)
                .px(space::S2)
                .pb(space::S2)
                // (Its underline lies on the rule under the row, in its place.)
                .mb(px(-1.))
                .cursor_pointer()
                .text_ui(TypeSize::Small)
                .border_b_2()
                .when(chosen, |d| d.border_color(c.text).text_color(c.text).medium())
                .when(!chosen, |d| d.border_color(gpui::transparent_black()).text_color(c.text_muted).hover(move |d| d.text_color(text)))
                .child(tab.label)
                .when_some(tab.on_click, |d, click| d.on_click(move |event, window, cx| click(event, window, cx)))
        });
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_wrap()
            .gap(space::S1)
            .when(self.rule, |d| d.border_b_1().border_color(c.border))
            .children(tabs)
    }
}
