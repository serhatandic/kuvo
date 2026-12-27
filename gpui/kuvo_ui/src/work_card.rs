//! A piece of work one can see into: what it is, who's on it and where, what can be seen of it, and
//! how it stands. Three stand side by side in the app's first minutes: an example's, and then what
//! was found in the person's own projects, each a press away from being done ([`JobCard`]).
//!
//! What can be seen of it is one of the pictures below. They come in as [`Time`] goes by
//! ([`Time::over`] for one that's simply there).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    marks::{DotSize, StatusDot},
    stage::{Time, crosses, ease_out},
    tab_order,
    theme::{ActiveTheme, Colors, MONO_FONT, StyledType, TextRole, mix},
};

/// Its parts, in points at the usual size.
pub const HEAD: f32 = 58.;
pub const FOOT: f32 = 38.;
pub const PAD: f32 = 14.;
/// How large its mark is, and where the mark's middle is from its upper left corner.
pub const MARK: f32 = 22.;
pub const MARK_AT: [f32; 2] = [PAD + MARK / 2., HEAD / 2.];
/// How tall its title and the line under it are.
const NAMES: f32 = 35.;
/// From its left edge to its words.
pub const WORDS: f32 = PAD + MARK + 11.;
pub const CORNER: f32 = 16.;

/// How a piece of work stands, as its foot says it.
#[derive(Clone, Debug, PartialEq)]
pub enum Standing {
    /// What's known of it; nobody's on it.
    Fact(SharedString),
    /// What it needs is on its way.
    Waits(SharedString),
    AtWork(SharedString),
    /// It has to be done again.
    Back(SharedString),
    Done(SharedString),
}

/// The icon size nearest to a small one's, `k` times as large.
pub fn icon_at(k: f32) -> IconSize {
    match k {
        k if k < 1.08 => IconSize::Nav,
        k if k < 1.22 => IconSize::Medium,
        k if k < 1.36 => IconSize::Large,
        k if k < 1.5 => IconSize::Card,
        _ => IconSize::XLarge,
    }
}

impl Standing {
    pub fn words(&self) -> &SharedString {
        match self {
            Self::Fact(words) | Self::Waits(words) | Self::AtWork(words) | Self::Back(words) | Self::Done(words) => words,
        }
    }

    /// On one line, `k` times the usual size.
    pub fn drawn(&self, k: f32, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let mark = match self {
            Self::Fact(_) => None,
            Self::Waits(_) => Some(crate::small::spinner("waits", icon_at(k), c.text_muted).into_any_element()),
            Self::AtWork(_) => Some(StatusDot::new(c.success).halo().into_any_element()),
            Self::Back(_) => Some(StatusDot::new(c.warning).size(DotSize::Small).into_any_element()),
            Self::Done(_) => Some(Icon::new(IconName::Check).size(icon_at(k)).color(c.success).into_any_element()),
        };
        let ink = if matches!(self, Self::Back(_)) { c.warning_text } else { c.text_muted };
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8. * k))
            .text_size(px(13. * k))
            .line_height(px(18. * k))
            .text_color(ink)
            .children(mark.map(|mark| div().w(px(14. * k)).flex_none().flex().justify_center().child(mark)))
            .child(div().min_w_0().truncate().child(self.words().clone()))
            .into_any_element()
    }
}

/// How it stands by now, each from when it holds, crossing over from the one before.
pub fn standing(all: &[(f32, Standing)], time: &Time, k: f32, cx: &App) -> AnyElement {
    let now = all.iter().rposition(|(from, _)| time.past(*from)).unwrap_or(0);
    let (from, said) = &all[now];
    if now == 0 {
        return said.drawn(k, cx);
    }
    crosses(time.ramp(*from, 0.3), true, all[now - 1].1.drawn(k, cx), said.drawn(k, cx)).into_any_element()
}

/// Who's on what: the two lines beside a card's mark, or three where its title needs two (`lines`).
fn names(title: SharedString, on: SharedString, lines: usize, k: f32, c: &Colors) -> Div {
    let title = div().text_role(TextRole::RowTitle).text_size(px(14. * k)).line_height(px(18. * k)).text_color(c.text).text_ellipsis().child(title);
    div()
        .flex_1()
        .min_w_0()
        .child(if lines > 1 { title.line_clamp(lines) } else { title.truncate() })
        .child(div().pt(px(1.)).text_role(TextRole::RowDetail).text_size(px(12. * k)).line_height(px(16. * k)).text_color(c.text_muted).truncate().child(on))
}

/// What's in a card, as large as what it's put in. Its frame is whoever draws it's: one on its way
/// somewhere has another shape at each moment.
#[derive(IntoElement)]
pub struct WorkCard {
    title: SharedString,
    on: SharedString,
    mark: Option<AnyElement>,
    body: Option<AnyElement>,
    foot: Option<AnyElement>,
    one_line: bool,
    k: f32,
}

impl WorkCard {
    pub fn new(title: impl Into<SharedString>, on: impl Into<SharedString>) -> Self {
        Self { title: title.into(), on: on.into(), mark: None, body: None, foot: None, one_line: false, k: 1. }
    }

    /// The mark of who does it. Without one its place is kept.
    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    /// What can be seen of it.
    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    pub fn foot(mut self, foot: impl IntoElement) -> Self {
        self.foot = Some(foot.into_any_element());
        self
    }

    /// Its head and foot on one line and no picture, for a small window.
    pub fn one_line(mut self, one_line: bool) -> Self {
        self.one_line = one_line;
        self
    }

    /// `k` times the usual size.
    pub fn scale(mut self, k: f32) -> Self {
        self.k = k;
        self
    }
}

impl RenderOnce for WorkCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (c, k) = (&cx.theme().colors, self.k);
        let mark = div().size(px(MARK * k)).flex_none().flex().items_center().justify_center().children(self.mark);
        let head = div().px(px(PAD * k)).flex().gap(px(11. * k));
        if self.one_line {
            return head.items_center().size_full().child(mark).child(names(self.title, self.on, 1, k, c)).children(self.foot.map(|foot| div().flex_none().child(foot)));
        }
        // (The mark is where it is beside a title of one line, too.)
        let head = head.min_h(px(HEAD * k)).pt(px((HEAD - NAMES) / 2. * k)).child(mark.mt(px((NAMES - MARK) / 2. * k))).child(names(self.title, self.on, 2, k, c));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(head.flex_none())
            .child(div().flex_1().min_h_0().overflow_hidden().children(self.body))
            .child(div().h(px(FOOT * k)).flex_none().px(px(PAD * k)).flex().items_center().children(self.foot.map(|foot| div().flex_1().min_w_0().child(foot))))
    }
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type HoverHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// A first job: a piece of work found in one of the person's projects, done with one press anywhere
/// on it. Once it's asked for it says how it stands, and can't be pressed again.
#[derive(IntoElement)]
pub struct JobCard {
    id: ElementId,
    work: WorkCard,
    foot: Standing,
    /// How it stood before, and how far from there it is.
    was: Option<(Standing, f32)>,
    lit: bool,
    pressed: bool,
    /// Whether there's room for its foot on one line.
    says: bool,
    focus: Option<FocusHandle>,
    on_click: Option<ClickHandler>,
    on_hover: Option<HoverHandler>,
}

impl JobCard {
    pub fn new(id: impl Into<ElementId>, work: WorkCard, foot: Standing) -> Self {
        Self { id: id.into(), work, foot, was: None, lit: false, pressed: false, says: true, focus: None, on_click: None, on_hover: None }
    }

    /// It stood like this until a moment ago: `p` of the way from there.
    pub fn was(mut self, before: Standing, p: f32) -> Self {
        self.was = Some((before, p)).filter(|_| p < 1.);
        self
    }

    /// The pointer or the keyboard is on it: its arrow answers too. (Told by [`Self::on_hover`].)
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// Asked for: it's under way, and stays where it is.
    pub fn asked(mut self, asked: bool) -> Self {
        self.pressed = asked;
        self
    }

    /// `false` leaves its foot out, on one line that has no room for it.
    pub fn says(mut self, says: bool) -> Self {
        self.says = says;
        self
    }

    pub fn track_focus(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    /// What's in it, without its frame and what it answers to: for one on its way to its place.
    pub fn inside(self, cx: &App) -> WorkCard {
        let (c, k) = (&cx.theme().colors, self.work.k);
        let foot = match self.was {
            Some((before, p)) => crosses(p, true, before.drawn(k, cx), self.foot.drawn(k, cx)).into_any_element(),
            None => self.foot.drawn(k, cx),
        };
        let send = (!self.pressed).then(|| {
            let (fill, ink) = if self.lit { (c.accent, c.text_on_accent) } else { (c.element, c.icon) };
            div().flex_none().size(px(24. * k)).rounded_full().flex().items_center().justify_center().bg(fill).child(Icon::new(IconName::ArrowUp).size(IconSize::XSmall).color(ink))
        });
        let foot = if self.work.one_line {
            div().flex().items_center().gap(px(10.)).children(self.says.then_some(foot)).children(send)
        } else {
            div().w_full().flex().items_center().gap(px(8.)).child(div().flex_1().min_w_0().child(foot)).children(send)
        };
        self.work.foot(foot)
    }
}

impl RenderOnce for JobCard {
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (id, focus, on_click, on_hover) = (self.id.clone(), self.focus.take(), self.on_click.take(), self.on_hover.take());
        let (name, about): (SharedString, SharedString) = (self.work.title.clone(), format!("{}. {}", self.work.on, self.foot.words()).into());
        let (lit, pressed) = (self.lit && !self.pressed, self.pressed);
        let selector = id.to_string();
        let ring = crate::button::offset_focus_ring(c.surface, c.focus_ring);
        div()
            .id(id)
            .debug_selector(move || selector)
            .size_full()
            .rounded(px(CORNER))
            .bg(if lit { c.elevated.blend(c.hover) } else { c.elevated })
            .shadow(cx.theme().card_shadow())
            .role(gpui::Role::Button)
            .aria_label(name)
            .aria_description(about)
            .when_some(focus.filter(|_| !pressed), |d, focus| d.track_focus(&tab_order::stop(&focus)))
            .when_some(on_hover, |d, hover| d.on_hover(move |on, window, cx| hover(on, window, cx)))
            .when_some(on_click.filter(|_| !pressed), |d, click| {
                d.cursor_pointer().tab_index(0).focus_visible(move |s| s.shadow(ring)).active(move |s| s.bg(c.elevated.blend(c.pressed))).on_click(move |event, window, cx| click(event, window, cx))
            })
            .child(self.inside(cx))
    }
}

/// A question as the app asks one, `k` times its size, with its answers: the example's. Once one is
/// picked the others only stand there.
#[derive(IntoElement)]
pub struct QuestionCard {
    title: SharedString,
    detail: SharedString,
    waits: SharedString,
    answers: Vec<(ElementId, SharedString, FocusHandle, ClickHandler)>,
    picked: Option<usize>,
    k: f32,
}

impl QuestionCard {
    /// `waits`: what its end says while it stands open.
    pub fn new(title: impl Into<SharedString>, detail: impl Into<SharedString>, waits: impl Into<SharedString>) -> Self {
        Self { title: title.into(), detail: detail.into(), waits: waits.into(), answers: Vec::new(), picked: None, k: 1. }
    }

    pub fn answer(mut self, id: impl Into<ElementId>, words: impl Into<SharedString>, focus: FocusHandle, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.answers.push((id.into(), words.into(), focus, Rc::new(handler)));
        self
    }

    pub fn picked(mut self, picked: Option<usize>) -> Self {
        self.picked = picked;
        self
    }

    pub fn scale(mut self, k: f32) -> Self {
        self.k = k;
        self
    }
}

impl RenderOnce for QuestionCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (c, k, picked) = (cx.theme().colors.clone(), self.k, self.picked);
        let ring = crate::button::offset_focus_ring(c.elevated, c.focus_ring);
        let answers = self.answers.into_iter().enumerate().map(|(ix, (id, words, focus, click))| {
            let on = picked == Some(ix);
            let (selector, ring, over, down) = (id.to_string(), ring.clone(), c.hover, c.pressed);
            div()
                .id(id)
                .debug_selector(move || selector)
                .role(gpui::Role::Button)
                .aria_label(words.clone())
                .h(px(42. * k))
                .px(px(10. * k))
                .rounded(px(9. * k))
                .when(on, |d| d.bg(c.hover))
                .flex()
                .items_center()
                .gap(px(11. * k))
                .child(div().size(px(20. * k)).flex_none().rounded(px(5. * k)).bg(c.elevated.blend(c.selected)).flex().items_center().justify_center().text_size(px(11.5 * k)).text_color(c.text_muted).child((ix + 1).to_string()))
                .child(div().flex_1().min_w_0().truncate().text_size(px(14. * k)).line_height(px(20. * k)).text_color(c.text).child(words))
                .when(on, |d| d.child(Icon::new(IconName::Check).size(icon_at(k * 1.14)).color(c.success)))
                .when(picked.is_none(), |d| {
                    d.track_focus(&tab_order::stop(&focus))
                        .tab_index(0)
                        .cursor_pointer()
                        .hover(move |s| s.bg(over))
                        .active(move |s| s.bg(down))
                        .focus_visible(move |s| s.shadow(ring))
                        .on_click(move |event, window, cx| click(event, window, cx))
                })
        });
        div()
            .w_full()
            .rounded(px(18.))
            .bg(c.elevated)
            .border_1()
            .border_color(c.border_strong)
            .shadow(cx.theme().elevated_shadow())
            .px(px(10. * k))
            .pt(px(14. * k))
            .pb(px(10. * k))
            .flex()
            .flex_col()
            .gap(px(8. * k))
            .child(
                div()
                    .px(px(10. * k))
                    .flex()
                    .items_center()
                    .gap(px(12. * k))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.5 * k)).line_height(px(21. * k)).medium().text_color(c.text).child(self.title))
                            .child(div().text_size(px(12.5 * k)).line_height(px(17. * k)).text_color(c.text_muted).child(self.detail)),
                    )
                    .when(picked.is_none(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(6. * k))
                                .text_size(px(12. * k))
                                .text_color(c.warning_text)
                                .child(div().size(px(6. * k)).rounded_full().bg(c.warning))
                                .child(self.waits),
                        )
                    }),
            )
            .child(div().flex().flex_col().gap(px(2. * k)).children(answers))
    }
}

/// A file changed and not committed, with its lines added and removed where git counts them.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangedFile {
    pub name: SharedString,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

/// Its rows come one after the other.
fn row(time: &Time, ix: usize, h: f32, k: f32) -> Div {
    div().h(px(h * k)).flex_none().flex().items_center().opacity(ease_out(time.ramp(0.06 * ix as f32, 0.3)))
}

fn picture(k: f32) -> Div {
    div().size_full().px(px(PAD * k)).flex().flex_col().justify_center()
}

fn read(d: Div, k: f32) -> Div {
    d.text_size(px(13. * k)).line_height(px(18. * k))
}

/// The files changed and not committed yet: as many as have room (four).
pub fn files(files: &[ChangedFile], time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let count = |mark: &str, lines: Option<u64>| lines.filter(|lines| *lines > 0).map_or_else(SharedString::default, |lines| format!("{mark}{lines}").into());
    picture(k)
        .children(files.iter().take(4).enumerate().map(|(ix, file)| {
            row(time, ix, 24., k)
                .gap(px(8. * k))
                .font_family(MONO_FONT)
                .text_size(px(11.5 * k))
                .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(file.name.clone()))
                .child(div().flex_none().text_color(c.diff_added).child(count("+", file.added)))
                .child(div().min_w(px(24. * k)).flex_none().text_right().text_color(c.diff_removed).child(count("−", file.removed)))
        }))
        .into_any_element()
}

/// Commits, newest first (three), on the line they're on. Each its words and how long ago.
pub fn commits(commits: &[(SharedString, SharedString)], time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let shown = commits.len().min(3);
    picture(k)
        .children(commits[..shown].iter().enumerate().map(|(ix, (words, when))| {
            read(row(time, ix, 30., k), k)
                .relative()
                .gap(px(11. * k))
                .when(ix + 1 < shown, |d| d.child(div().absolute().left(px(3. * k)).top(px(15. * k)).w(px(1.)).h(px(30. * k)).bg(c.border_strong)))
                .child(div().relative().size(px(7. * k)).flex_none().rounded_full().bg(if ix == 0 { c.text } else { c.text_faint }))
                .child(div().flex_1().min_w_0().truncate().text_color(c.text).child(words.clone()))
                .child(div().flex_none().text_size(px(12. * k)).text_color(c.text_muted).child(when.clone()))
        }))
        .into_any_element()
}

/// Folders where projects often are.
pub fn folders(names: &[SharedString], time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    picture(k)
        .children(names.iter().take(3).enumerate().map(|(ix, name)| {
            read(row(time, ix, 30., k), k).gap(px(9. * k)).text_color(c.text).child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon)).child(div().min_w_0().truncate().child(name.clone()))
        }))
        .into_any_element()
}

/// Where a repository's address goes, once the card is pressed.
pub fn address(words: impl Into<SharedString>, time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    picture(k)
        .child(read(row(time, 0, 36., k), k).px(px(12. * k)).rounded(px(9.)).bg(c.element).text_color(c.text_muted).child(div().min_w_0().truncate().child(words.into())))
        .into_any_element()
}

/// What someone might want made, each in a few words.
pub fn ideas(ideas: &[SharedString], time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    picture(k)
        .children(ideas.iter().take(3).enumerate().map(|(ix, words)| read(row(time, ix, 30., k), k).text_color(c.text).child(div().min_w_0().truncate().child(words.clone()))))
        .into_any_element()
}

/// What an agent does to a line of code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeLine {
    Same,
    Goes,
    Comes,
}

/// Code being changed: each line, and when something happens to it. One that goes was there all
/// along.
pub fn change(lines: &[(CodeLine, &'static str, f32)], time: &Time, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .size_full()
        .px(px(6. * k))
        .flex()
        .flex_col()
        .justify_center()
        .font_family(MONO_FONT)
        .text_size(px(11. * k))
        .line_height(px(20. * k))
        .children(lines.iter().map(|(kind, words, when)| {
            let p = ease_out(time.ramp(*when, 0.25));
            let (mark, wash, ink, h, there) = match kind {
                CodeLine::Same => ("", gpui::transparent_black(), c.text_muted, 20., p),
                CodeLine::Goes => ("−", c.diff_removed_wash.opacity(p), mix(c.text_muted, c.diff_removed, p), 20., ease_out(time.ramp(0.06, 0.25))),
                CodeLine::Comes => ("+", c.diff_added_wash.opacity(p), c.diff_added, 20. * p, p),
            };
            div()
                .h(px(h * k))
                .overflow_hidden()
                .rounded(px(4.))
                .px(px(10. * k))
                .flex()
                .gap(px(8. * k))
                .opacity(there)
                .bg(wash)
                .text_color(ink)
                .child(div().w(px(8. * k)).flex_none().opacity(p).child(mark))
                .child(div().whitespace_nowrap().child(words.replace(' ', "\u{a0}")))
        }))
        .into_any_element()
}

/// One try of something that takes time: from when, what it's called, how long it takes and whether
/// that's quick enough.
#[derive(Clone, Copy, Debug)]
pub struct Try {
    pub from: f32,
    pub name: &'static str,
    pub secs: f32,
    pub good: bool,
}

/// How long something takes, tried again and again. A bar grows as long as its try runs (a third of
/// it here), in a card `w` wide.
pub fn tries(tries: &[Try], time: &Time, w: f32, k: f32, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let track = w - 2. * PAD * k;
    let longest = tries.iter().map(|each| each.secs).fold(0.1, f32::max);
    picture(k)
        .gap(px(15. * k * k))
        .children(tries.iter().map(|each| {
            let ran = time.ramp(each.from, each.secs.max(0.12) * 0.32);
            let known = each.good && ran >= 1.;
            div()
                .opacity(ease_out(time.ramp(each.from, 0.2)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_end()
                        .text_size(px(12. * k))
                        .line_height(px(17. * k))
                        .text_color(c.text_muted)
                        .child(each.name)
                        .child(div().tabular().text_size(px(15. * k)).line_height(px(19. * k)).medium().text_color(if known { c.success } else { c.text }).child(format!("{:.1} s", each.secs * ran))),
                )
                .child(
                    div().mt(px(5. * k)).h(px(5. * k)).w(px(track)).rounded_full().bg(c.border_strong)
                        .child(div().h_full().w(px((track * each.secs / longest * ran).max(5. * k))).rounded_full().bg(if each.good { c.success } else { c.text_faint })),
                )
        }))
        .into_any_element()
}

/// A month on a page whose light look turns dark: `p` of the way. In a card `w` wide, `h` tall.
pub fn month(name: &'static str, year: &'static str, p: f32, w: f32, h: f32, k: f32, cx: &App) -> AnyElement {
    let art = cx.theme().colors.art.page;
    let w = w - 2. * PAD * k;
    let page = |paper: Hsla, ink: Hsla| {
        let title = div()
            .flex()
            .justify_between()
            .items_center()
            .text_size(px(12. * k))
            .line_height(px(16. * k))
            .text_color(ink)
            .child(div().medium().child(name))
            .child(div().opacity(0.55).child(year));
        div().w(px(w)).h(px(h)).rounded(px(8. * k)).bg(paper).px(px(12. * k)).py(px(10. * k)).flex().flex_col().justify_between().child(title).children((0..5).map(|week| {
            div().flex().justify_between().children((0..7).map(|day| {
                let date = week * 7 + day;
                let ink = if (1..=31).contains(&date) { ink.opacity(0.8) } else { gpui::transparent_black() };
                div()
                    .w(px(24. * k))
                    .h(px(20. * k))
                    .rounded(px(5. * k))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11. * k))
                    .line_height(px(14. * k))
                    .text_color(ink)
                    .when(date == 25, |d| d.bg(art.mark).text_color(art.on_mark))
                    .child(date.to_string())
            }))
        }))
    };
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .w(px(w))
                .h(px(h))
                .when(p < 1., |d| d.child(page(art.light, art.on_light)))
                .child(div().absolute().left_0().top_0().h_full().w(px(w * p)).overflow_hidden().child(page(art.dark, art.on_dark))),
        )
        .into_any_element()
}
