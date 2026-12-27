//! The one card for everything that asks the person something: a question, a permission, something
//! for the Vault, a page's code, an integration's form, and what an agent proposes. Four parts,
//! always in this order:
//!
//! - the head: who or what asks ([`AskLead`]), the ask, a line under it, the asker's own reason, and at its end "Waits for
//!   you" where something stands still until it's answered, which of several it is, and the fold;
//! - what it's about: a command, the lines that differ, a text, facts ([`AskFact`]) or rows
//!   ([`AskRow`]);
//! - what the person gives: answers to pick ([`AskOption`]), a field, or nothing but the buttons;
//! - the foot: what an answer does or what came of it, then no, what else there is, and yes.
//!
//! Folded, it's one row of the block on the message box ([`AskFold`]). Answered, the same card without its
//! lift is what's left in the conversation, with what came of it in the answers' place.
//!
//! It holds no state and knows no kind of ask: its parts, words and buttons are its owner's. The
//! lock is only for what Kuvo itself asks for the Vault, never for an agent's own words.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    AvatarFrame, Divider, Icon, IconName, IconSize, KeyCap, ScrollFade, Tone,
    button::focus_ring,
    icon::{Mark, provider_mark, provider_mark_color},
    row::card_piece,
    small::{Checkbox, spinner},
    theme::{ActiveTheme as _, StyledType as _, TypeSize, radius, space},
};

/// The room at its sides.
pub const SIDE: Pixels = px(14.);
/// The tile its icon sits in, and the size of a bot's face there.
pub const LEAD: Pixels = px(28.);
/// What it says while something stands still until it's answered.
pub const WAITS: &str = "Waits for you";

type Press = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// What stays of a text that gives way to its answers: about three lines.
const TEXT_LEAST: Pixels = px(64.);
/// What the head and the foot take of a card, about.
const AROUND: Pixels = px(108.);

/// Whether a title is a text to read, which may take more room than its card has.
pub fn is_long(title: &str) -> bool {
    title.lines().count() > 3 || title.chars().count() > 300
}

/// `text`, scrolled in the room it's given, with a fade while there's more. The wheel moves only
/// it until it's at its end, then what it's in.
fn scrolled(id: String, text: impl IntoElement, ground: Hsla, window: &mut Window, cx: &mut App) -> gpui::Div {
    let scroll = window.use_keyed_state(SharedString::from(format!("{id}-scroll")), cx, |_, _| gpui::ScrollHandle::new()).read(cx).clone();
    let (own, selector) = (scroll.clone(), id.clone());
    div()
        .relative()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .on_scroll(move |event, window, cx| {
                    let down = event.delta.pixel_delta(window.line_height()).y < px(0.);
                    let (at, most) = (-own.offset().y, own.max_offset().y);
                    let moves = if down { at < most } else { at > px(0.) };
                    if moves {
                        cx.stop_propagation();
                    }
                })
                .child(text),
        )
        .child(ScrollFade::bottom(ground).while_more(scroll))
}

/// A question and its `answer` in `room`: the question's text takes what the answers leave, and
/// scrolls there.
fn asked(id: String, question: SharedString, answer: AnyElement, room: Option<Pixels>, ground: Hsla, window: &mut Window, cx: &mut App) -> gpui::Div {
    let ink = cx.theme().colors.text;
    let words = div().pb(space::S1).text_ui(TypeSize::Body).text_color(ink).child(question);
    let Some(room) = room else { return div().child(words).child(answer) };
    // (How tall the answers are is known once they were laid out.)
    let taken = window.use_keyed_state(SharedString::from(format!("{id}-taken")), cx, |_, _| px(0.));
    let left = (room - *taken.read(cx)).max(TEXT_LEAST);
    div()
        .child(scrolled(id, words, ground, window, cx).max_h(left))
        .child(
            div().relative().child(answer).child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        if *taken.read(cx) != bounds.size.height {
                            taken.update(cx, |taken, _| *taken = bounds.size.height);
                            window.defer(cx, |window, _| window.refresh());
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            ),
        )
}

/// Who or what asks, at the card's start.
pub enum AskLead {
    /// An icon in a tile.
    Icon(IconName),
    /// A coding agent's mark in a tile, in its maker's colour where it has one.
    Mark(&'static str, Option<Hsla>),
    /// A bot's face, at its own size ([`LEAD`], or larger where it's what the card is about).
    Face(AnyElement),
}

impl AskLead {
    pub fn face(face: impl IntoElement) -> Self {
        Self::Face(face.into_any_element())
    }

    /// The mark of the coding agent `provider` is, where Kuvo has one.
    pub fn agent(provider: &str) -> Option<Self> {
        let (_, path) = provider_mark(provider)?;
        Some(Self::Mark(path, provider_mark_color(provider)))
    }

    /// On its own, as a row's face.
    pub fn alone(self, cx: &App) -> AnyElement {
        self.draw(cx)
    }

    fn draw(self, cx: &App) -> AnyElement {
        match self {
            Self::Face(face) => face,
            small => AvatarFrame::new(LEAD).tile().child(small.small(cx)).into_any_element(),
        }
    }

    /// Without its tile.
    fn small(self, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        match self {
            Self::Icon(icon) => Icon::new(icon).size(IconSize::Nav).color(c.icon).into_any_element(),
            Self::Mark(path, color) => Mark::new(path).icon_size(IconSize::Nav).color(color.unwrap_or(c.icon)).into_any_element(),
            Self::Face(face) => face,
        }
    }
}

impl From<IconName> for AskLead {
    fn from(icon: IconName) -> Self {
        Self::Icon(icon)
    }
}

enum Part {
    /// As it is, at the card's sides.
    Plain(AnyElement),
    /// Under its label.
    Labelled(SharedString, AnyElement),
    /// Under a question, one of several.
    Asked(SharedString, AnyElement),
    /// Under a hairline as wide as the text.
    Ruled(AnyElement),
    /// From edge to edge, between two lines (what differs).
    Band(AnyElement),
    /// One of several rows, from edge to edge under a line.
    Row(AnyElement),
}

#[derive(IntoElement)]
pub struct AskFrame {
    id: SharedString,
    lead: AskLead,
    title: AnyElement,
    line: Option<SharedString>,
    /// The asker's own words, and the same with whose they are.
    reason: Option<(SharedString, SharedString)>,
    waits: bool,
    end: Vec<AnyElement>,
    parts: Vec<Part>,
    said: Vec<(Option<Tone>, SharedString)>,
    /// What a failure said word for word, shown on hover.
    technical: Option<SharedString>,
    working: Option<SharedString>,
    aside: Option<AnyElement>,
    actions: Vec<AnyElement>,
    most: Option<Pixels>,
    long: bool,
    scroll: Option<gpui::ScrollHandle>,
    lifted: bool,
    focused: bool,
}

impl AskFrame {
    /// `title`: the ask, or the name of what's proposed, as words or as a field
    /// ([`crate::TextField::inline`]).
    pub fn new(id: impl Into<SharedString>, lead: impl Into<AskLead>, title: impl IntoElement) -> Self {
        Self {
            id: id.into(), lead: lead.into(), title: title.into_any_element(), line: None, reason: None, waits: false, end: Vec::new(),
            parts: Vec::new(), said: Vec::new(), technical: None, working: None, aside: None, actions: Vec::new(), most: None, long: false, scroll: None, lifted: false, focused: false,
        }
    }

    /// Who asks and why, or what it is ("New skill"), under its title.
    pub fn line(mut self, line: Option<impl Into<SharedString>>) -> Self {
        self.line = line.map(Into::into).filter(|line| !line.trim().is_empty());
        self
    }

    /// Why `asker` asks, in its own words: two quiet lines at most, apart from the card's own line
    /// over them. All of it, and whose words they are, shows on hover and is read out.
    pub fn reason(mut self, asker: &str, why: Option<&str>) -> Self {
        self.reason = why.map(|why| (why.to_owned().into(), format!("{asker} says: {why}").into()));
        self
    }

    /// Something stands still until it's answered.
    pub fn waits(mut self, waits: bool) -> Self {
        self.waits = waits;
        self
    }

    /// At its head's end: which of several it is, the fold, or Show Again on one turned down.
    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end.push(end.into_any_element());
        self
    }

    /// Anything of its owner's, at the card's sides: a command, a field, the answers to pick.
    pub fn part(mut self, part: impl IntoElement) -> Self {
        self.parts.push(Part::Plain(part.into_any_element()));
        self
    }

    /// A text under its label ("Used when").
    pub fn labelled(mut self, label: impl Into<SharedString>, text: impl IntoElement) -> Self {
        self.parts.push(Part::Labelled(label.into(), text.into_any_element()));
        self
    }

    /// One of several questions, with what answers it.
    pub fn asked(mut self, question: impl Into<SharedString>, answer: impl IntoElement) -> Self {
        self.parts.push(Part::Asked(question.into(), answer.into_any_element()));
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

    /// One of several things proposed together (a bot of a team).
    pub fn row(mut self, row: AskRow) -> Self {
        self.parts.push(Part::Row(row.into_any_element()));
        self
    }

    /// A line beside its answers: quiet, or in `tone`. What went wrong is said here in words.
    pub fn said(mut self, tone: Option<Tone>, words: impl Into<SharedString>) -> Self {
        self.said.push((tone, words.into()));
        self
    }

    /// What went wrong, in plain words, and its `technical` text on hover.
    pub fn failed(mut self, words: impl Into<SharedString>, technical: Option<impl Into<SharedString>>) -> Self {
        self.technical = technical.map(Into::into);
        self.said(Some(Tone::Error), words)
    }

    /// What's being done since the yes, with a turning mark.
    pub fn working(mut self, words: impl Into<SharedString>) -> Self {
        self.working = Some(words.into());
        self
    }

    /// The quiet way to something else ("Use a Saved Item…"), at the foot's start.
    pub fn aside(mut self, aside: impl IntoElement) -> Self {
        self.aside = Some(aside.into_any_element());
        self
    }

    /// One of its answers: no first, the one that goes ahead last.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// The tallest it is, all of it. Past that a long text gives way first and scrolls, so what
    /// answers it stays in sight; then its middle scrolls. The foot always shows.
    pub fn most_height(mut self, most: Pixels) -> Self {
        self.most = Some(most);
        self
    }

    /// Its title is a text of its own ([`is_long`]), which can give way to what answers it.
    pub fn long_title(mut self, long: bool) -> Self {
        self.long = long;
        self
    }

    /// Its owner's hold on the middle's scroll, whose items are the parts in order.
    pub fn scroll(mut self, scroll: &gpui::ScrollHandle) -> Self {
        self.scroll = Some(scroll.clone());
        self
    }

    /// Over a conversation rather than in it.
    pub fn lifted(mut self) -> Self {
        self.lifted = true;
        self
    }

    /// It has the keyboard: its edge says so, as a field's does.
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }
}

impl RenderOnce for AskFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shadow = cx.theme().card_shadow();
        let c = cx.theme().colors.clone();
        let id = self.id;
        let named = |part: &str| format!("{id}-{part}");
        let waits = self.waits.then(|| waits_mark(named("waits"), cx));
        let ground = if self.lifted { c.surface } else { c.card };
        let (most, gives) = (self.most, self.long && self.most.is_some());
        let title = if gives { scrolled(named("title"), self.title, ground, window, cx).into_any_element() } else { self.title };
        let head = div()
            .flex()
            // (A long title gives way before the middle does.)
            .map(|d| if gives { d.flex_shrink(1000.).min_h(TEXT_LEAST + space::S10) } else { d.flex_none() })
            .items_start()
            .gap(px(10.))
            .pl(SIDE)
            .pr(px(10.))
            .py(space::S3)
            .child(div().flex_none().child(self.lead.draw(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(gives, |d| d.self_stretch().min_h_0().flex().flex_col())
                    // (One line alone sits at the middle of its tile.)
                    .when(self.line.is_none() && self.reason.is_none(), |d| d.pt(space::S1))
                    .child(div().w_full().min_w_0().when(gives, |d| d.min_h_0().flex().flex_col()).text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                    .children(self.line.map(|line| {
                        let selector = named("line");
                        div().flex_none().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_muted).child(line)
                    }))
                    .children(self.reason.map(|(why, said)| {
                        let selector = named("reason");
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .role(Role::Label)
                            .aria_label(said.clone())
                            .flex_none()
                            .mt(space::S1_5)
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(why)
                            .tooltip(move |_, cx| crate::menu::Tooltip::label(said.clone()).build(cx))
                    })),
            )
            .when(waits.is_some() || !self.end.is_empty(), |d| {
                d.child(div().flex_none().min_h(px(24.)).flex().items_center().gap(space::S1).children(waits).children(self.end))
            });
        let bands = self.parts.iter().any(|part| matches!(part, Part::Band(_)));
        let ends = self.said.is_empty() && self.working.is_none() && self.aside.is_none() && self.actions.is_empty();
        let count = self.parts.len();
        let room = most.map(|most| most - AROUND);
        let parts: Vec<AnyElement> = self.parts.into_iter().enumerate().map(|(at, part)| match part {
            Part::Plain(part) => div().px(SIDE).pb(space::S3).text_ui(TypeSize::Small).text_color(c.text).child(part).into_any_element(),
            Part::Labelled(label, text) => div()
                .px(SIDE)
                .pb(space::S3)
                .when(bands, |d| d.pt(space::S2))
                .child({
                    let selector = named(&format!("label-{label}"));
                    div().debug_selector(move || selector).pb(space::S0_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child(label)
                })
                .child(div().text_ui(TypeSize::Small).text_color(c.text).child(text))
                .into_any_element(),
            Part::Asked(question, answer) => div()
                .px(SIDE)
                .pb(space::S3)
                .child(asked(format!("{id}-asked-{at}"), question, answer, room, ground, window, cx))
                .into_any_element(),
            Part::Ruled(text) => div()
                .px(SIDE)
                .pb(space::S3)
                .child(Divider::horizontal().mb(space::S3))
                .child(div().text_ui(TypeSize::Small).text_color(c.text).child(text))
                .into_any_element(),
            Part::Band(band) => div()
                .child(Divider::horizontal())
                // (Last on the card, it has the card's own corners.)
                .child(div().bg(c.sunken).when(ends && at + 1 == count, |d| d.pb(space::S1_5).rounded_b(radius::POPOVER - px(1.))).child(band))
                .when(at + 1 < count, |d| d.child(Divider::horizontal()))
                .into_any_element(),
            Part::Row(row) => div().child(Divider::horizontal()).child(row).into_any_element(),
        }).collect();
        let body = (count > 0).then(|| {
            let selector = named("body");
            let scroll = self.scroll.unwrap_or_else(|| window.use_keyed_state((gpui::ElementId::from(id.clone()), "body"), cx, |_, _| gpui::ScrollHandle::new()).read(cx).clone());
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
                        .when(most.is_some(), |d| d.overflow_y_scroll().track_scroll(&scroll))
                        .children(parts.into_iter().map(|part| div().flex_none().w_full().min_w_0().child(part))),
                )
                // More than fits: it fades, so nobody says yes without seeing that there's more.
                .when(most.is_some(), |d| d.child(ScrollFade::bottom(ground).while_more(scroll)))
        });
        let speaks = !self.said.is_empty() || self.working.is_some();
        // (Beside the quiet way out there's no room for a sentence: it has a line of its own.)
        let own_line = self.aside.is_some() && self.said.iter().any(|(tone, _)| matches!(tone, Some(Tone::Error | Tone::Warning)));
        let technical = self.technical;
        let foot = (speaks || self.aside.is_some() || !self.actions.is_empty()).then(|| {
            let working = self.working.map(|words| {
                let selector = named("working");
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .role(Role::Status)
                    .aria_label(words.clone())
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .text_color(c.text_muted)
                    .child(spinner(SharedString::from(named("spinner")), IconSize::XSmall, c.text_muted))
                    .child(div().min_w_0().child(words))
            });
            let said = self.said.into_iter().enumerate().map(|(at, (tone, words))| {
                let selector = match (&tone, at) {
                    (Some(Tone::Error), _) => named("failed"),
                    (_, 0) => named("said"),
                    _ => named(&format!("said-{at}")),
                };
                let color = match tone {
                    Some(Tone::Error) => c.danger,
                    Some(Tone::Warning) => c.warning_text,
                    _ => c.text_muted,
                };
                let mark = match tone {
                    Some(Tone::Success) => Some((IconName::Check, c.success)),
                    Some(tone @ (Tone::Error | Tone::Warning)) => Some((IconName::Warning, tone.color(cx))),
                    _ => None,
                };
                let technical = technical.clone().filter(|_| tone == Some(Tone::Error));
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .when(tone == Some(Tone::Error), |d| d.role(Role::Alert).aria_label(words.clone()))
                    .when_some(technical.clone(), |d, technical| d.aria_description(technical))
                    .flex()
                    .items_start()
                    .gap(space::S2)
                    .text_color(color)
                    .children(mark.map(|(icon, color)| div().flex_none().pt(px(1.)).child(Icon::new(icon).size(IconSize::XSmall).color(color))))
                    .child(div().min_w_0().child(words))
                    .when_some(technical, |d, technical| d.tooltip(move |_, cx| crate::menu::Tooltip::new(technical.clone()).build(cx)))
            });
            let words = speaks.then(|| div().flex().flex_col().gap(space::S0_5).text_ui(TypeSize::Caption).children(working).children(said));
            let (over, beside) = if own_line { (words, None) } else { (None, words) };
            div()
                .flex_none()
                .child(Divider::horizontal())
                .children(over.map(|over| over.px(SIDE).pt(space::S2)))
                .child(
                    div()
                        .min_h(px(44.))
                        .pl(SIDE)
                        .pr(px(10.))
                        .py(space::S2)
                        .flex()
                        // (Too narrow for both: the words take a line, the answers go under it.)
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_x(space::S3)
                        .gap_y(space::S2)
                        // (A button's own room at its sides hangs out: its words start where the
                        // card's do.)
                        .children(self.aside.map(|aside| div().flex_none().max_w_full().ml(-space::S2).child(aside)))
                        .child(
                            div()
                                .flex_1()
                                .when(beside.is_some(), |d| d.min_w(px(200.)))
                                .max_w_full()
                                .children(beside),
                        )
                        .child(div().min_w_0().max_w_full().flex().flex_wrap().items_center().justify_end().gap(space::S1_5).children(self.actions)),
                )
        });
        let selector = id.to_string();
        card_piece(true, true, cx)
            .debug_selector(move || selector)
            .min_w_0()
            .min_h_0()
            .when_some(most, |d, most| d.max_h(most))
            .flex()
            .flex_col()
            .when(self.lifted, |d| d.bg(c.surface).border_color(c.border_strong).shadow(shadow))
            .when(self.focused, |d| d.shadow(focus_ring(c.focus_ring)))
            .child(head)
            .children(body)
            .children(foot)
    }
}

/// Something waits for the person: the same mark on its card and where it came from.
pub fn waits_mark(selector: String, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1_5)
        .text_ui(TypeSize::Caption)
        .text_color(c.warning_text)
        .child(div().size(px(7.)).rounded_full().bg(c.warning))
        .child(WAITS)
        .into_any_element()
}

/// Folded: one line for everything that waits, as a row of the block on the message box
/// ([`crate::OnBox`]).
#[derive(IntoElement)]
pub struct AskFold {
    id: SharedString,
    lead: AskLead,
    title: SharedString,
    detail: Option<SharedString>,
    waits: bool,
    more: usize,
    on_click: Option<Press>,
}

impl AskFold {
    /// `lead`: a face of 16 px, where it's one.
    pub fn new(id: impl Into<SharedString>, lead: impl Into<AskLead>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), lead: lead.into(), title: title.into(), detail: None, waits: false, more: 0, on_click: None }
    }

    pub fn waits(mut self, waits: bool) -> Self {
        self.waits = waits;
        self
    }

    /// What it's about, after the ask: a command.
    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into).filter(|detail| !detail.trim().is_empty());
        self
    }

    /// How many more wait behind it.
    pub fn more(mut self, more: usize) -> Self {
        self.more = more;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl AskFold {
    fn others(&self) -> Option<SharedString> {
        (self.more > 0).then(|| format!("and {} more", self.more).into())
    }

    /// What a screen reader says of it: the ask, that something waits, and how many more there are.
    fn spoken(&self) -> String {
        let waits = self.waits.then(|| WAITS.into());
        [Some(self.title.clone()), self.detail.clone(), waits, self.others()].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
}

impl RenderOnce for AskFold {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (more, said) = (self.others(), self.spoken());
        let (selector, waits) = (self.id.to_string(), format!("{}-waits", self.id));
        let (hover, pressed, accent) = (c.hover, c.pressed, c.accent);
        crate::on_box::row()
            .id(self.id)
            .debug_selector(move || selector)
            .role(Role::Button)
            .aria_label(said)
            .aria_expanded(false)
            .tab_index(0)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .focus_visible(move |s| crate::button::line_focus(s, accent, hover))
            .when_some(self.on_click, |d, press| d.on_click(move |event, window, cx| press(event, window, cx)))
            .child(div().flex_none().child(self.lead.small(cx)))
            .child(
                div().flex_1().min_w_0().flex().gap(space::S1_5)
                    .child(div().map(|d| if self.detail.is_some() { d.flex_none().max_w_full() } else { d.flex_1().min_w_0() }).truncate().child(self.title))
                    .children(self.detail.map(|detail| div().flex_1().min_w_0().truncate().text_color(c.text_muted).child(detail))),
            )
            .when(self.waits, |d| d.child(waits_mark(waits, cx)))
            .children(more.map(|more| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(more)))
            .child(div().w(crate::on_box::END).flex_none().flex().justify_center().child(Icon::new(IconName::ChevronUp).size(IconSize::Nav).color(c.icon)))
    }
}

/// One answer to pick: its number (or its check, where several can be), its words, and what it
/// means under them.
#[derive(IntoElement)]
pub struct AskOption {
    id: SharedString,
    title: SharedString,
    detail: Option<SharedString>,
    number: Option<usize>,
    many: bool,
    picked: bool,
    quiet: bool,
    disabled: bool,
    on_click: Option<Press>,
}

impl AskOption {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), title: title.into(), detail: None, number: None, many: false, picked: false, quiet: false, disabled: false, on_click: None }
    }

    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into).filter(|detail| !detail.trim().is_empty());
        self
    }

    /// The key that picks it.
    pub fn number(mut self, number: Option<usize>) -> Self {
        self.number = number;
        self
    }

    /// One or more can be picked: it's a checkbox.
    pub fn many(mut self, many: bool) -> Self {
        self.many = many;
        self
    }

    pub fn picked(mut self, picked: bool) -> Self {
        self.picked = picked;
        self
    }

    /// Not an answer yet: it opens a line for one ("Something else…").
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for AskOption {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (selector, text) = (self.id.to_string(), format!("{}-text", self.id));
        let (hover, pressed, ring) = (c.hover, c.pressed, c.focus_ring);
        let key = format!("{}-key", self.id);
        let mark = if self.picked {
            div().size(px(18.)).flex().items_center().justify_center().map(|d| if self.many { d.rounded(radius::SMALL) } else { d.rounded_full() }).bg(c.accent)
                .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.text_on_accent)).into_any_element()
        } else if self.many {
            div().size(px(18.)).rounded(radius::SMALL).border_1().border_color(c.border_strong).bg(c.surface).into_any_element()
        } else if let Some(number) = self.number {
            KeyCap::new(number.to_string()).faint(self.disabled).into_any_element()
        } else {
            div().size(px(18.)).flex().items_center().justify_center()
                .child(div().size(px(14.)).rounded_full().border_1().border_color(c.border_strong)).into_any_element()
        };
        let role = if self.quiet { Role::Button } else if self.many { Role::CheckBox } else { Role::RadioButton };
        div()
            .id(self.id)
            .debug_selector(move || selector)
            .role(role)
            .aria_label(self.title.clone())
            .when(!self.quiet, |d| d.aria_toggled(self.picked.into()))
            .when_some(self.detail.clone(), |d, detail| d.aria_description(detail))
            .w_full()
            .min_w_0()
            .min_h(px(32.))
            .px(space::S2)
            .py(space::S1_5)
            .flex()
            .items_start()
            .gap(px(10.))
            .rounded(radius::NAV)
            .when(self.picked, |d| d.bg(c.selected))
            .child(div().flex_none().debug_selector(move || key).pt(px(1.)).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(move || text)
                    .child(div().text_ui(TypeSize::Body).text_color(if self.disabled { c.text_faint } else if self.quiet { c.text_muted } else { c.text }).child(self.title))
                    .children(self.detail.map(|detail| div().text_ui(TypeSize::Caption).text_color(if self.disabled { c.text_faint } else { c.text_muted }).child(detail))),
            )
            .when(!self.disabled, |d| {
                d.cursor_pointer()
                    .tab_index(0)
                    .hover(move |s| s.bg(hover))
                    .active(move |s| s.bg(pressed))
                    .focus_visible(move |s| s.shadow(focus_ring(ring)))
                    .when_some(self.on_click, |d, press| d.on_click(move |event, window, cx| press(event, window, cx)))
            })
    }
}

/// What a fact is about, at its start.
pub enum FactIcon {
    Icon(IconName),
    /// A coding agent's mark, in its maker's colour where it has one.
    Mark(&'static str, Option<Hsla>),
}

impl FactIcon {
    /// The mark of the coding agent `provider` is, where Kuvo has one.
    pub fn agent(provider: &str) -> Option<Self> {
        let (_, path) = provider_mark(provider)?;
        Some(Self::Mark(path, provider_mark_color(provider)))
    }
}

impl From<IconName> for FactIcon {
    fn from(icon: IconName) -> Self {
        Self::Icon(icon)
    }
}

/// One fact on a line: when a bot works, which plan it uses, where a page is.
#[derive(IntoElement)]
pub struct AskFact {
    icon: FactIcon,
    words: AnyElement,
    changed: bool,
    end: Option<AnyElement>,
}

impl AskFact {
    pub fn new(icon: impl Into<FactIcon>, words: impl IntoElement) -> Self {
        Self { icon: icon.into(), words: words.into_any_element(), changed: false, end: None }
    }

    /// It's different from what the card said before.
    pub fn changed(mut self, changed: bool) -> Self {
        self.changed = changed;
        self
    }

    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end = Some(end.into_any_element());
        self
    }
}

impl RenderOnce for AskFact {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let words = if self.changed { changed(self.words, cx) } else { self.words };
        div()
            .w_full()
            .min_h(px(26.))
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(match self.icon {
                FactIcon::Icon(icon) => Icon::new(icon).size(IconSize::Nav).color(c.icon).into_any_element(),
                FactIcon::Mark(path, color) => Mark::new(path).icon_size(IconSize::Nav).color(color.unwrap_or(c.icon)).into_any_element(),
            })
            .child(div().flex_1().min_w_0().child(words))
            .children(self.end.map(|end| div().flex_none().child(end)))
    }
}

/// The start of a text, and how to read all of it: its first lines as they wrap here, with a
/// button that says how many there are. What fits is only the text.
#[derive(IntoElement)]
pub struct AskText {
    id: SharedString,
    text: SharedString,
    first: usize,
    changed: bool,
    on_all: Press,
    on_press: Option<Press>,
}

impl AskText {
    pub fn new(id: impl Into<SharedString>, text: impl Into<SharedString>, first: usize, on_all: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        Self { id: id.into(), text: text.into(), first, changed: false, on_all: Rc::new(on_all), on_press: None }
    }

    /// It's different from what the card said before.
    pub fn changed(mut self, changed: bool) -> Self {
        self.changed = changed;
        self
    }

    /// A press on the text itself: it can be written in.
    pub fn on_press(mut self, press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(press));
        self
    }
}

impl RenderOnce for AskText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        // (How many lines it takes depends on the room, known once it was laid out.)
        let room = window.use_keyed_state((gpui::ElementId::from(self.id.clone()), "room"), cx, |_, _| px(0.));
        let width = *room.read(cx);
        let size = TypeSize::Small;
        let count = if width > px(0.) {
            let run = gpui::TextRun { len: self.text.len(), font: window.text_style().font(), color: c.text, background_color: None, underline: None, strikethrough: None };
            window.text_system().shape_text(self.text.clone(), size.size(), &[run], Some(width), None).map_or(0, |lines| lines.iter().map(|line| line.wrap_boundaries.len() + 1).sum())
        } else {
            0
        };
        let folds = count > self.first;
        // (Empty lines aren't its start.)
        let start = if folds { SharedString::from(self.text.lines().filter(|line| !line.trim().is_empty()).collect::<Vec<_>>().join("\n")) } else { self.text.clone() };
        let (selector, all) = (self.id.to_string(), format!("{}-all", self.id));
        let hover = c.hover;
        let words = div().id(self.id.clone()).debug_selector(move || selector).w_full().min_w_0().line_clamp(self.first).text_ellipsis().child(start);
        let words = match self.on_press {
            Some(press) => words.rounded(radius::SMALL).cursor_text().hover(move |s| s.bg(hover)).on_click(move |event, window, cx| press(event, window, cx)).into_any_element(),
            None => words.into_any_element(),
        };
        let on_all = self.on_all;
        div()
            .relative()
            .w_full()
            .text_ui(size)
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        if *room.read(cx) != bounds.size.width {
                            room.update(cx, |room, _| *room = bounds.size.width);
                            window.defer(cx, |window, _| window.refresh());
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(if self.changed { changed(words, cx) } else { words })
            .when(folds, |d| {
                let selector = all.clone();
                d.child(div().pt(space::S1).flex().debug_selector(move || selector).child(
                    crate::Button::new(SharedString::from(all), format!("Show All {count} Lines")).ghost().size(crate::ButtonSize::Small).hanging().on_click(move |event, window, cx| on_all(event, window, cx)),
                ))
            })
    }
}

/// `part` washed: it's different from what the card said before. The wash reaches past it, so
/// nothing moves as it comes or goes.
pub fn changed(part: impl IntoElement, cx: &App) -> AnyElement {
    div().flex().child(div().min_w_0().mx(-space::S1).px(space::S1).rounded(radius::SMALL).bg(cx.theme().colors.accent.opacity(0.16)).child(part)).into_any_element()
}

/// One of several things a card proposes together: left out or in, its face, its name and what it
/// would do.
#[derive(IntoElement)]
pub struct AskRow {
    id: SharedString,
    face: AnyElement,
    title: SharedString,
    words: SharedString,
    small: Option<SharedString>,
    picked: Option<bool>,
    on_toggle: Option<Rc<dyn Fn(bool, &mut Window, &mut App)>>,
    end: Option<AnyElement>,
    came: Option<Tone>,
    on_press: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

impl AskRow {
    pub fn new(id: impl Into<SharedString>, face: impl IntoElement, title: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), face: face.into_any_element(), title: title.into(), words: words.into(), small: None, picked: None, on_toggle: None, end: None, came: None, on_press: None }
    }

    pub fn small(mut self, small: impl Into<SharedString>) -> Self {
        self.small = Some(small.into());
        self
    }

    /// It can be left out of the yes.
    pub fn picked(mut self, picked: bool, on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.picked = Some(picked);
        self.on_toggle = Some(Rc::new(on_toggle));
        self
    }

    /// What came of it, where its pick was: made, or not.
    pub fn came(mut self, tone: Tone) -> Self {
        self.came = Some(tone);
        self
    }

    /// Opens to all it sets, by a press on it or on the arrow at its end.
    pub fn on_press(mut self, press: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(press));
        self
    }

    /// What came of it, or a way to all of it.
    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end = Some(end.into_any_element());
        self
    }
}

impl RenderOnce for AskRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let selector = self.id.to_string();
        let out = self.picked == Some(false);
        let words = if out { c.text_faint } else { c.text };
        let check = self.picked.zip(self.on_toggle).map(|(picked, toggle)| Checkbox::new(SharedString::from(format!("{}-in", self.id)), picked).on_change(move |on, window, cx| toggle(on, window, cx)));
        let mark = self.came.map(|tone| {
            let icon = if tone == Tone::Success { IconName::Check } else { IconName::Warning };
            Icon::new(icon).size(IconSize::Nav).color(tone.color(cx))
        });
        let arrow = self.on_press.clone().map(|press| {
            crate::Button::icon_only(SharedString::from(format!("{}-open", self.id)), IconName::ChevronRight, "Open").accessible_name(format!("Open {}", self.title)).size(crate::ButtonSize::Small)
                .on_click(move |_, window, cx| press(window, cx))
        });
        let hover = c.hover;
        let id = SharedString::from(format!("{}-row", self.id));
        div()
            .id(id)
            .debug_selector(move || selector)
            .when_some(self.on_press, |d, press| d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(move |_, window, cx| press(window, cx)))
            .px(SIDE)
            .py(px(10.))
            .flex()
            .items_center()
            .gap(space::S3)
            // (A press on its pick is only that.)
            .children(check.map(|check| div().id("in").flex_none().on_click(|_, _, cx| cx.stop_propagation()).child(check)))
            .children(mark.map(|mark| div().flex_none().child(mark)))
            .child(div().flex_none().when(out, |d| d.opacity(0.45)).child(self.face))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(words)
                    .child(div().text_ui(TypeSize::Body).medium().child(self.title))
                    .when(!self.words.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).child(self.words)))
                    .children(self.small.map(|small| div().text_ui(TypeSize::Caption).text_color(if out { c.text_faint } else { c.text_muted }).child(small))),
            )
            .children(self.end.map(|end| div().flex_none().child(end)))
            .children(arrow.map(|arrow| div().flex_none().child(arrow)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_a_screen_reader_says_the_ask_that_it_waits_and_the_rest() {
        let fold = || AskFold::new("fold", IconName::Terminal, "Run this command?");
        assert_eq!(fold().spoken(), "Run this command?");
        assert_eq!(fold().waits(true).more(2).spoken(), "Run this command?, Waits for you, and 2 more");
    }
}
