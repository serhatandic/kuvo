//! The rows of a card that sums up what's behind it (a conversation's Activity): one line a
//! section, the entries under it or in its list, a question asked in an entry's place, and the
//! header of a list opened in the card's place. Nothing here changes its height under the pointer.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Window, canvas, div, prelude::FluentBuilder as _, px,
};

use crate::{
    button::{Button, ButtonSize},
    icon::{Icon, IconName, IconSize},
    menu::Tooltip,
    path::text_width,
    popover::ROW_SIDE,
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// A line's height, and an entry's that has one line.
pub const SUMMARY_ROW: Pixels = px(30.);
/// A line of an entry's title, and what stands beside it.
const TITLE_LINE: Pixels = px(18.);

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type OnAnswer = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// How a part of a line's words, or an entry's value, is said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Voice {
    #[default]
    Quiet,
    /// It waits on you.
    Attention,
    /// It failed.
    Failed,
}

impl Voice {
    fn color(self, cx: &App) -> Hsla {
        let c = &cx.theme().colors;
        match self {
            Self::Quiet => c.text_muted,
            Self::Attention => c.warning_text,
            Self::Failed => c.danger,
        }
    }
}

/// Whether the pointer is on the element `id` names, kept between frames; and what tells it.
fn over(id: &SharedString, window: &mut Window, cx: &mut App) -> (bool, impl Fn(&bool, &mut Window, &mut App) + use<>) {
    let state = window.use_keyed_state(ElementId::from((ElementId::from(id.clone()), "over")), cx, |_, _| false);
    let on = *state.read(cx);
    (on, move |now: &bool, _: &mut Window, cx: &mut App| {
        state.update(cx, |here, cx| if *here != *now {
            *here = *now;
            cx.notify();
        })
    })
}

/// Whether `text` was cut where it was last drawn, and an element that measures it there.
fn cut(id: &SharedString, text: SharedString, size: Pixels, lines: usize, window: &mut Window, cx: &mut App) -> (bool, impl IntoElement + use<>) {
    let was = window.use_keyed_state(ElementId::from((ElementId::from(id.clone()), "cut")), cx, |_, _| Rc::new(Cell::new(false))).read(cx).clone();
    let now = was.clone();
    let measure = canvas(
        move |bounds, window, cx| {
            let cut = text_width(&text, size, cx) > bounds.size.width * lines as f32;
            if now.replace(cut) != cut {
                // (Drawn again once this frame's drawn: a refresh while it's drawn does nothing.)
                window.defer(cx, |window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    (was.get(), measure)
}

/// A section on one line: its name, quiet words that already say what's going on in it, and at the
/// right how many it opens. Under the pointer the number gives its place to the chevron, or to an
/// action on all of them.
#[derive(IntoElement)]
pub struct SummaryLine {
    id: SharedString,
    name: SharedString,
    lead: Option<AnyElement>,
    words: Vec<(SharedString, Voice)>,
    count: Option<usize>,
    at_least: bool,
    action: Option<AnyElement>,
    pointed: bool,
    on_click: Option<OnClick>,
}

impl SummaryLine {
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self { id: id.into(), name: name.into(), lead: None, words: Vec::new(), count: None, at_least: false, action: None, pointed: false, on_click: None }
    }

    /// Between its name and its words: a status dot, the marks of who works.
    pub fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    /// More words, right after those it has.
    pub fn words(mut self, words: impl Into<SharedString>, voice: Voice) -> Self {
        match self.words.last_mut() {
            // (One run of quiet words, cut once where there's no room for it.)
            Some((said, Voice::Quiet)) if voice == Voice::Quiet => *said = format!("{said}{}", words.into()).into(),
            _ => self.words.push((words.into(), voice)),
        }
        self
    }

    /// How many it opens; none where that isn't known.
    pub fn count(mut self, count: Option<usize>) -> Self {
        self.count = count;
        self
    }

    /// There may be more than the number says ("60+").
    pub fn at_least(mut self, at_least: bool) -> Self {
        self.at_least = at_least;
        self
    }

    /// Shown in the number's place under the pointer.
    pub fn action(mut self, action: Option<impl IntoElement>) -> Self {
        self.action = action.map(IntoElement::into_any_element);
        self
    }

    /// Drawn as under the pointer (the gallery, shots).
    pub fn pointed(mut self, pointed: bool) -> Self {
        self.pointed = pointed;
        self
    }

    /// Opens what it sums up. Without it, it's only read.
    pub fn on_click(mut self, click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for SummaryLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id;
        let (on, tell) = over(&id, window, cx);
        let on = on || self.pointed;
        let all: SharedString = self.words.iter().map(|(words, _)| words.as_ref()).collect::<String>().into();
        let (is_cut, measure) = cut(&id, all.clone(), TypeSize::Caption.size(), 1, window, cx);
        let named = |part: &str| format!("{id}-{part}");
        let (selector, name_at, words_at, said_at) = (id.to_string(), named("name"), named("words"), named(&format!("words-{all}")));
        let count = self.count.map(|count| format!("{count}{}", if self.at_least { "+" } else { "" }));
        let count_at = count.as_ref().map(|count| named(&format!("count-{count}")));
        let opens = self.on_click.is_some();
        let end = match self.action.filter(|_| on) {
            Some(action) => div().flex_none().mr(-space::S1).child(action).into_any_element(),
            None => div()
                .relative()
                .flex_none()
                .min_w(space::S3)
                .flex()
                .justify_end()
                .child(
                    div().text_ui(TypeSize::Caption).tabular().text_color(c.text_muted).when(on && opens, |d| d.invisible())
                        .when_some(count_at, |d, at| d.debug_selector(move || at))
                        .children(count),
                )
                .when(on && opens, |d| {
                    d.child(div().absolute().inset_0().flex().items_center().justify_end().child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_muted)))
                })
                .into_any_element(),
        };
        // (Each part has its room before the next gets any, and is cut with "…" where there's too
        // little: what needs you is said first.)
        let said = self.words.into_iter().enumerate().rev().fold(None, |rest: Option<gpui::Div>, (n, (words, voice))| {
            let at = format!("{id}-said-{n}");
            let part = div().debug_selector(move || at).flex_none().max_w_full().truncate().text_color(voice.color(cx)).child(words);
            Some(div().flex_1().min_w_0().flex().child(part).children(rest))
        });
        let words = div()
            .relative()
            .debug_selector(move || words_at)
            .flex_1()
            .min_w_0()
            .child(measure)
            .child(
                div().debug_selector(move || said_at).w_full().flex().overflow_hidden().whitespace_nowrap().text_ui(TypeSize::Caption)
                    .children(said),
            );
        div()
            .id(id)
            .debug_selector(move || selector)
            .flex_none()
            .w_full()
            .min_w_0()
            .h(SUMMARY_ROW)
            .px(ROW_SIDE)
            .rounded(radius::NAV)
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .on_hover(tell)
            .when(on && opens, |d| d.bg(c.hover))
            .when(is_cut, |d| d.tooltip(move |_, cx| Tooltip::new(all.clone()).build(cx)))
            .when_some(self.on_click, |d, click| {
                d.tab_index(0).cursor_pointer().focus_visible(move |d| d.bg(c.hover).border_1().border_color(c.accent)).on_click(move |event, window, cx| click(event, window, cx))
            })
            .child(div().debug_selector(move || name_at).flex_none().child(self.name))
            .children(self.lead.map(|lead| div().flex_none().mr(-space::S0_5).child(lead)))
            .child(words)
            .child(end)
    }
}

/// One of what a section holds: a mark, its title, quiet words under it, and a short value at the
/// right (how long, when, "failed"). Under the pointer its action takes the value's place.
#[derive(IntoElement)]
pub struct SummaryEntry {
    id: SharedString,
    title: SharedString,
    lead: Option<AnyElement>,
    lines: usize,
    detail: Option<(SharedString, bool)>,
    waits: bool,
    value: Option<(SharedString, Voice)>,
    dot: Option<Hsla>,
    action: Option<AnyElement>,
    offer: Option<AnyElement>,
    ended: bool,
    away: bool,
    pointed: bool,
    on_click: Option<OnClick>,
}

impl SummaryEntry {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), title: title.into(), lead: None, lines: 1, detail: None, waits: false, value: None, dot: None, action: None, offer: None, ended: false, away: false, pointed: false, on_click: None }
    }

    /// Its mark, in a slot as wide as every other entry's.
    pub fn lead(mut self, lead: Option<impl IntoElement>) -> Self {
        self.lead = Some(lead.map_or_else(|| div().into_any_element(), IntoElement::into_any_element));
        self
    }

    /// In a list: its title on up to two lines, with room around it.
    pub fn listed(mut self) -> Self {
        self.lines = 2;
        self
    }

    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(|detail| (detail.into(), false));
        self
    }

    /// The detail: why it waits on the person.
    pub fn waits(mut self, why: impl Into<SharedString>) -> Self {
        (self.detail, self.waits) = (Some((why.into(), false)), true);
        self
    }

    /// A command, a path: the detail as it's typed.
    pub fn typed_detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(|detail| (detail.into(), true));
        self
    }

    pub fn value(mut self, value: Option<impl Into<SharedString>>, voice: Voice) -> Self {
        self.value = value.map(|value| (value.into(), voice));
        self
    }

    /// Beside its value: it waits on you.
    pub fn dot(mut self, dot: Option<Hsla>) -> Self {
        self.dot = dot;
        self
    }

    /// Shown in the value's place under the pointer.
    pub fn action(mut self, action: Option<impl IntoElement>) -> Self {
        self.action = action.map(IntoElement::into_any_element);
        self
    }

    /// What it needs of the person, always shown, in the value's place. Its action has room beside it,
    /// so nothing moves under the pointer.
    pub fn offer(mut self, offer: Option<impl IntoElement>) -> Self {
        self.offer = offer.map(IntoElement::into_any_element);
        self
    }

    /// It ended: quieter than those still going.
    pub fn ended(mut self, ended: bool) -> Self {
        self.ended = ended;
        self
    }

    /// Its computer can't be reached: dimmed, its mark too.
    pub fn away(mut self, away: bool) -> Self {
        self.away = away;
        self
    }

    /// Drawn as under the pointer (the gallery, shots).
    pub fn pointed(mut self, pointed: bool) -> Self {
        self.pointed = pointed;
        self
    }

    pub fn on_click(mut self, click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for SummaryEntry {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id;
        let (on, tell) = over(&id, window, cx);
        let on = on || self.pointed;
        let (is_cut, measure) = cut(&id, self.title.clone(), TypeSize::Small.size(), self.lines, window, cx);
        let one = self.lines == 1;
        let named = |part: &str| format!("{id}-{part}");
        let (selector, title_at) = (id.to_string(), named("title"));
        let value_at = self.value.as_ref().map(|(value, _)| named(&format!("value-{value}")));
        let acting = on && self.action.is_some();
        let (action, offer) = match self.offer {
            Some(offer) => {
                let beside = self.action.take().map(|action| div().when(!on, |d| d.invisible()).child(action));
                (None, Some(div().flex_none().flex().items_center().gap(space::S0_5).children(beside).child(offer).into_any_element()))
            }
            None => (self.action, None),
        };
        let end = match action.filter(|_| on) {
            _ if offer.is_some() => offer.expect("what's offered"),
            // (No taller than the line it's on, so nothing moves.)
            Some(action) => div().flex_none().h(TITLE_LINE).mr(-space::S1).flex().items_center().child(action).into_any_element(),
            None => div()
                .flex_none()
                .h(TITLE_LINE)
                .flex()
                .items_center()
                .gap(space::S1_5)
                .children(self.dot.map(|color| crate::marks::status_dot(color).size(crate::marks::DotSize::Small)))
                .children(self.value.map(|(value, voice)| {
                    div().when_some(value_at, |d, at| d.debug_selector(move || at)).text_ui(TypeSize::Caption).tabular().text_color(voice.color(cx)).child(value)
                }))
                .into_any_element(),
        };
        let full = self.title.clone();
        let title = div().relative().w_full().min_w_0().child(measure).child(
            div().debug_selector(move || title_at).w_full().min_w_0().line_height(TITLE_LINE)
                .map(|d| if one { d.truncate() } else { d.line_clamp(2).text_ellipsis() })
                .child(self.title),
        );
        div()
            .id(id)
            .debug_selector(move || selector)
            .flex_none()
            .w_full()
            .min_w_0()
            .px(ROW_SIDE)
            .rounded(radius::NAV)
            .flex()
            .gap(space::S2)
            .map(|d| if one { d.h(SUMMARY_ROW).items_center() } else { d.py(space::S1_5).items_start() })
            .text_ui(TypeSize::Small)
            .text_color(if self.ended || self.away { c.text_muted } else { c.text })
            .on_hover(tell)
            .when(on && (self.on_click.is_some() || acting), |d| d.bg(c.hover))
            .when(is_cut, |d| d.tooltip(move |_, cx| Tooltip::new(full.clone()).build(cx)))
            .when_some(self.on_click, |d, click| {
                d.tab_index(0).cursor_pointer().focus_visible(move |d| d.bg(c.hover).border_1().border_color(c.accent)).on_click(move |event, window, cx| click(event, window, cx))
            })
            .children(self.lead.map(|lead| {
                div().flex_none().w(space::S5).h(TITLE_LINE).flex().items_center().justify_center().when(self.away, |d| d.opacity(0.5)).child(lead)
            }))
            .child(div().flex_1().min_w_0().flex().flex_col().child(title).children(self.detail.map(|(detail, typed)| {
                let dot = self.waits.then(|| crate::marks::status_dot(c.warning).size(crate::marks::DotSize::Small));
                div().w_full().min_w_0().flex().items_center().gap(space::S1_5).children(dot).child(div().flex_1().min_w_0().truncate()
                    .text_color(if self.waits { c.warning_text } else { c.text_muted })
                    .map(|d| if typed { d.text_mono(TypeSize::Caption) } else { d.text_ui(TypeSize::Caption) })
                    .child(detail))
            })))
            .child(end)
    }
}

/// A question about an entry, asked in its place: as tall as it, so the list doesn't move, or with
/// the whole command the person is to allow.
#[derive(IntoElement)]
pub struct SummaryQuestion {
    id: SharedString,
    question: SharedString,
    about: SharedString,
    command: Option<SharedString>,
    keep: SharedString,
    go: SharedString,
    on_keep: Option<OnAnswer>,
    on_go: Option<OnAnswer>,
}

impl SummaryQuestion {
    /// `about`: what it's asked of. Its buttons are found by tests as `{id}-keep` and `{id}-go`.
    pub fn new(id: impl Into<SharedString>, question: impl Into<SharedString>, about: impl Into<SharedString>, go: impl Into<SharedString>) -> Self {
        Self { id: id.into(), question: question.into(), about: about.into(), command: None, keep: "Keep".into(), go: go.into(), on_keep: None, on_go: None }
    }

    /// Whether `command` may run, which is shown whole: nobody allows what they can't see.
    pub fn allows(id: impl Into<SharedString>, question: impl Into<SharedString>, about: impl Into<SharedString>, command: impl Into<SharedString>) -> Self {
        Self { command: Some(command.into()), keep: "Not Now".into(), ..Self::new(id, question, about, "Allow") }
    }

    pub fn on_keep(mut self, keep: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_keep = Some(Box::new(keep));
        self
    }

    pub fn on_go(mut self, go: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_go = Some(Box::new(go));
        self
    }
}

impl RenderOnce for SummaryQuestion {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (selector, keep_id, go_id, command_at) = (self.id.to_string(), format!("{}-keep", self.id), format!("{}-go", self.id), format!("{}-command", self.id));
        let whole = self.command.is_some();
        let said = |d: gpui::Div| if whole { d } else { d.truncate() };
        let keep = Button::new(SharedString::from(keep_id), self.keep).ghost().size(ButtonSize::Small).when_some(self.on_keep, |b, keep| b.on_click(move |_, window, cx| keep(window, cx)));
        let go = Button::new(SharedString::from(go_id), self.go).size(ButtonSize::Small).when_some(self.on_go, |b, go| b.on_click(move |_, window, cx| go(window, cx)));
        div()
            .debug_selector(move || selector)
            .flex_none()
            .w_full()
            .min_w_0()
            .px(ROW_SIDE)
            .py(space::S1_5)
            .rounded(radius::NAV)
            .bg(c.hover)
            .flex()
            .map(|d| if whole { d.flex_col().gap(space::S2) } else { d.items_center().gap(space::S1) })
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(
                div().when(!whole, |d| d.flex_1()).min_w_0().flex().flex_col()
                    .child(said(div().w_full().min_w_0().line_height(TITLE_LINE)).child(self.question))
                    .child(said(div().w_full().min_w_0().text_ui(TypeSize::Caption).text_color(c.text_muted)).child(self.about)),
            )
            .children(self.command.map(|command| {
                div().debug_selector(move || command_at).w_full().min_w_0().px(space::S2).py(space::S1_5)
                    .rounded(radius::SMALL).border_1().border_color(c.border).bg(c.sunken)
                    .text_mono(TypeSize::Caption).child(command)
            }))
            .map(|d| if whole { d.child(div().flex().justify_end().gap(space::S1).child(keep).child(go.primary())) } else { d.child(keep).child(go.destructive()) })
    }
}

/// Atop a list opened in its card's place: back, its title, and an action on all of it.
#[derive(IntoElement)]
pub struct SummaryHeader {
    id: SharedString,
    title: SharedString,
    back: SharedString,
    trailing: Option<AnyElement>,
    on_back: OnClick,
}

impl SummaryHeader {
    /// `back`: where the arrow goes ("Back to Activity"). Its button is found by tests as `{id}-back`.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, back: impl Into<SharedString>, on_back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        Self { id: id.into(), title: title.into(), back: back.into(), trailing: None, on_back: Box::new(on_back) }
    }

    pub fn trailing(mut self, trailing: Option<impl IntoElement>) -> Self {
        self.trailing = trailing.map(IntoElement::into_any_element);
        self
    }
}

impl RenderOnce for SummaryHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, on_back) = (self.id, self.on_back);
        let (selector, back_id) = (id.to_string(), format!("{id}-back"));
        div()
            .debug_selector(move || selector)
            .flex_none()
            .w_full()
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(space::S1_5)
            .pr(space::S1)
            .child(Button::icon_only(SharedString::from(back_id), IconName::ChevronLeft, self.back).ghost().size(ButtonSize::Small).on_click(on_back))
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(cx.theme().colors.text).child(self.title))
            .children(self.trailing)
    }
}
