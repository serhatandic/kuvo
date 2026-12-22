//! What an agent proposes, as a card to say yes or no to: what it is, what it would be (texts to
//! read or change in place, or only the lines that differ), and its answers. Once answered, the
//! same card is its record, with what came of it in the answers' place; turned down, it's one line.
//!
//! It holds no state and knows no kind of thing: its parts, words and buttons are its owner's.

use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    AvatarFrame, Divider, Icon, IconName, IconSize, ScrollFade, Tone,
    row::card_piece,
    theme::{ActiveTheme as _, StyledType as _, TypeSize, space},
};

/// The room at its sides.
pub const SIDE: Pixels = px(14.);

enum Part {
    /// Under its label.
    Labelled(SharedString, AnyElement),
    /// Under a hairline as wide as the text.
    Ruled(AnyElement),
    /// From edge to edge, between two lines (what differs).
    Band(AnyElement),
}

#[derive(IntoElement)]
pub struct ProposalCard {
    id: SharedString,
    icon: IconName,
    title: AnyElement,
    line: Option<SharedString>,
    end: Vec<AnyElement>,
    parts: Vec<Part>,
    said: Vec<(Option<Tone>, SharedString)>,
    actions: Vec<AnyElement>,
    most: Option<Pixels>,
    lifted: bool,
}

impl ProposalCard {
    /// `title`: its name, as words or as a field ([`crate::TextField::inline`]).
    pub fn new(id: impl Into<SharedString>, icon: IconName, title: impl IntoElement) -> Self {
        Self {
            id: id.into(), icon, title: title.into_any_element(), line: None, end: Vec::new(), parts: Vec::new(),
            said: Vec::new(), actions: Vec::new(), most: None, lifted: false,
        }
    }

    /// What it is, under its title ("New skill").
    pub fn line(mut self, line: Option<impl Into<SharedString>>) -> Self {
        self.line = line.map(Into::into);
        self
    }

    /// At its header's end: which of several it is, or Show Again on one turned down.
    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end.push(end.into_any_element());
        self
    }

    /// A text under its label ("Used when").
    pub fn labelled(mut self, label: impl Into<SharedString>, text: impl IntoElement) -> Self {
        self.parts.push(Part::Labelled(label.into(), text.into_any_element()));
        self
    }

    /// Its main text, under a line.
    pub fn text(mut self, text: impl IntoElement) -> Self {
        self.parts.push(Part::Ruled(text.into_any_element()));
        self
    }

    /// The lines that differ, from edge to edge ([`crate::output::DiffView::prose`]).
    pub fn band(mut self, band: impl IntoElement) -> Self {
        self.parts.push(Part::Band(band.into_any_element()));
        self
    }

    /// A line beside its answers: quiet, or in `tone`. What went wrong is said here in words.
    pub fn said(mut self, tone: Option<Tone>, words: impl Into<SharedString>) -> Self {
        self.said.push((tone, words.into()));
        self
    }

    /// One of its answers, the one that goes ahead last.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// The tallest what it proposes is shown: past it, that scrolls and the answers stay in sight.
    pub fn most_height(mut self, most: Pixels) -> Self {
        self.most = Some(most);
        self
    }

    /// Over a conversation rather than in it.
    pub fn lifted(mut self) -> Self {
        self.lifted = true;
        self
    }
}

impl RenderOnce for ProposalCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shadow = cx.theme().card_shadow();
        let c = cx.theme().colors.clone();
        let id = self.id;
        let named = |part: &str| format!("{id}-{part}");
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S3)
            .px(SIDE)
            .py(space::S3)
            .child(AvatarFrame::new(space::S8).tile().child(Icon::new(self.icon).size(IconSize::Nav).color(c.icon)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().w_full().min_w_0().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.title))
                    .children(self.line.map(|line| {
                        let selector = named("line");
                        div().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_muted).child(line)
                    })),
            )
            .children(self.end.into_iter().map(|end| div().flex_none().child(end)));
        let bands = self.parts.iter().any(|part| matches!(part, Part::Band(_)));
        let count = self.parts.len();
        let parts = self.parts.into_iter().enumerate().map(|(at, part)| match part {
            Part::Labelled(label, text) => div()
                .px(SIDE)
                .pb(space::S3)
                .when(bands, |d| d.pt(space::S2))
                .child(div().pb(space::S0_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child(label))
                .child(div().text_ui(TypeSize::Small).text_color(c.text).child(text))
                .into_any_element(),
            Part::Ruled(text) => div()
                .px(SIDE)
                .pb(space::S3)
                .child(Divider::horizontal().mb(space::S3))
                .child(div().text_ui(TypeSize::Small).text_color(c.text).child(text))
                .into_any_element(),
            Part::Band(band) => div()
                .child(Divider::horizontal())
                .child(div().bg(c.sunken).child(band))
                .when(at + 1 < count, |d| d.child(Divider::horizontal()))
                .into_any_element(),
        });
        let body = (count > 0).then(|| {
            let selector = named("body");
            let scroll = window.use_keyed_state((gpui::ElementId::from(id.clone()), "body"), cx, |_, _| gpui::ScrollHandle::new()).read(cx).clone();
            div()
                .relative()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .when_some(self.most, |d, most| d.max_h(most).overflow_y_scroll().track_scroll(&scroll))
                        .children(parts.map(|part| div().flex_none().w_full().min_w_0().child(part))),
                )
                // More than fits: it fades, so nobody says yes without seeing that there's more.
                .when(self.most.is_some(), |d| d.child(ScrollFade::bottom(if self.lifted { c.surface } else { c.card }).while_more(scroll)))
        });
        let foot = (!self.said.is_empty() || !self.actions.is_empty()).then(|| {
            let said = self.said.into_iter().enumerate().map(|(at, (tone, words))| {
                let selector = if at == 0 { named("said") } else { named(&format!("said-{at}")) };
                let color = match tone {
                    Some(Tone::Error | Tone::Warning) => tone.map_or(c.text_muted, |tone| tone.color(cx)),
                    _ => c.text_muted,
                };
                div()
                    .debug_selector(move || selector)
                    .flex()
                    .items_start()
                    .gap(space::S2)
                    .text_color(color)
                    .when(tone == Some(Tone::Success), |d| {
                        d.child(div().flex_none().pt(px(1.)).child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success)))
                    })
                    .child(div().min_w_0().child(words))
            });
            div()
                .flex_none()
                .child(Divider::horizontal())
                .child(
                    div()
                        .min_h(px(44.))
                        .pl(SIDE)
                        .pr(px(10.))
                        .py(space::S2)
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5).text_ui(TypeSize::Caption).children(said))
                        .child(div().flex_none().flex().items_center().gap(space::S1_5).children(self.actions)),
                )
        });
        let selector = id.to_string();
        card_piece(true, true, cx)
            .debug_selector(move || selector)
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when(self.lifted, |d| d.bg(c.surface).border_color(c.border_strong).shadow(shadow))
            .child(head)
            .children(body)
            .children(foot)
    }
}
