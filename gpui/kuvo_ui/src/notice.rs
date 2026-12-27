//! The one way a warning or an error is drawn: a plain row, as the Outputs popover's rows are.
//!
//! Severity shows only in the small icon's color (danger, warning, accent, or success for
//! something asked for that's done); a medium title says
//! what happened, one muted line says why or what next, and at most one quiet text action sits at
//! its end. No tinted box, no card in a card, no pill, no close button: a notice goes when what it
//! says is over, because whoever draws it stops drawing it.
//!
//! Two forms of the same row:
//! - [`Notice::inline`]: one line where it belongs (under a message, in an account row, under a
//!   turn, over the composer); its line wraps when it's long rather than hiding the box's words.
//! - [`Notice::listed`]: title over its line, a row in a popover (the title bar's notifications):
//!   never more than those two lines, each cut with "…" (why something failed is said whole, on as
//!   many as it takes: [`Notice::wraps`]), when it happened ([`Notice::at`]) at its line's end,
//!   never cut; beside both lines, a slot as tall as them ([`listed_slot`]) with one
//!   glyph centred in it at [`LISTED_GLYPH`], the same on every row: what it's about
//!   ([`Notice::mark`], a coding agent's mark) or its tone's icon.
//! - [`Notice::callout`]: the inline row standing on its own on a page, over or under what it's
//!   about rather than in a row of it, in a card's frame (no tint: the icon still says how
//!   serious), its line under its title, its sides a card's. A problem with a page as a whole, or
//!   what a flow ran into. What it's about can sit under its words ([`Notice::below`]): the
//!   things it names, how something stands, a box to tick, its buttons.
//!
//! The words are the box's: this draws them, and decides nothing.

use gpui::{
    AnyElement, App, ClickEvent, Hsla, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    theme::{radius, space},
};

/// How serious it is: only the icon's color says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Something stopped or failed.
    Error,
    /// Something needs you, or holds things up for now.
    Warning,
    /// News you may act on (an update ready).
    Info,
    /// Something asked for is done (you're on the waiting list).
    Success,
}

impl Tone {
    pub fn color(self, cx: &App) -> Hsla {
        let c = &cx.theme().colors;
        match self {
            Tone::Error => c.danger,
            Tone::Warning => c.warning,
            Tone::Info => c.accent,
            Tone::Success => c.success,
        }
    }

    /// The icon a notice of this tone shows unless it says another.
    pub fn icon(self) -> IconName {
        match self {
            Tone::Error | Tone::Warning => IconName::Warning,
            Tone::Info => IconName::Info,
            Tone::Success => IconName::Check,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    Inline,
    Listed,
    Callout,
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// One notice. `id` names it for the window: the row is found by `id`, its icon by `{id}-icon`, its
/// action by `{id}-action` (debug selectors, for tests and shots).
#[derive(IntoElement)]
pub struct Notice {
    id: SharedString,
    tone: Tone,
    icon: Option<IconName>,
    leading: Option<AnyElement>,
    mark: Option<crate::icon::Mark>,
    title: SharedString,
    detail: Option<SharedString>,
    action: Option<(SharedString, Handler, bool)>,
    trailing: Option<AnyElement>,
    below: Vec<AnyElement>,
    at: Option<SharedString>,
    form: Form,
    wraps: bool,
    selectable: Option<crate::markdown::Selectable>,
}

/// The least width a callout's words have beside its buttons ([`Notice::wraps`]).
const WORDS_BESIDE: gpui::Pixels = px(200.);

/// A listed row's icon slot: as tall as its two lines, beside both.
pub fn listed_slot() -> gpui::Pixels {
    TypeSize::Small.line_height() + px(1.) + TypeSize::Caption.line_height()
}

/// The one glyph in a listed row's slot, a mark or an icon alike, so no row's outweighs its words.
pub const LISTED_GLYPH: IconSize = IconSize::Card;

/// An inline notice's first line, and the room over and under it.
const INLINE_LINE: gpui::Pixels = px(20.);
const INLINE_ROOM: gpui::Pixels = px(4.);

impl Notice {
    /// How tall an [`Self::inline`] one's first line is, with the room around it.
    pub fn line_height() -> gpui::Pixels {
        INLINE_LINE + INLINE_ROOM * 2.
    }

    /// One line where it belongs: title, then its muted line, then its action.
    pub fn inline(id: impl Into<SharedString>, tone: Tone, title: impl Into<SharedString>) -> Self {
        Self::new(id.into(), tone, title.into(), Form::Inline)
    }

    /// One line, from words said as one sentence: what happened before its first ": ", and why
    /// (the box's words) after it, as its muted line ("Its changes couldn’t be read: …").
    pub fn said(id: impl Into<SharedString>, tone: Tone, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        match words.split_once(": ") {
            Some((what, why)) if !what.trim().is_empty() && !why.trim().is_empty() => Self::inline(id, tone, what.to_owned()).detail(why.to_owned()),
            _ => Self::inline(id, tone, words),
        }
    }

    /// A row in a list of notices (a popover): title over its muted line, its action at the end.
    pub fn listed(id: impl Into<SharedString>, tone: Tone, title: impl Into<SharedString>) -> Self {
        Self::new(id.into(), tone, title.into(), Form::Listed)
    }

    /// Standing on its own on a page, in a card's frame: an inline notice, drawn as one.
    pub fn callout(mut self) -> Self {
        self.form = Form::Callout;
        self
    }

    fn new(id: SharedString, tone: Tone, title: SharedString, form: Form) -> Self {
        Self { id, tone, icon: None, leading: None, mark: None, title, detail: None, action: None, trailing: None, below: Vec::new(), at: None, form, wraps: false, selectable: None }
    }

    /// Include both lines in a transcript's selection, after the words they describe.
    pub fn selectable(mut self, base: crate::markdown::Selectable) -> Self {
        self.selectable = Some(base);
        self
    }

    pub fn units(base: &[u32], title: &str, detail: &str) -> Vec<crate::selection::Unit> {
        use crate::selection::{Lead, Unit};
        let mut units = vec![Unit::new(&[base, &[0]].concat(), title, Lead::Paragraph)];
        // (Without a line, as one is drawn without: only its title.)
        if !detail.trim().is_empty() {
            units.push(Unit::new(&[base, &[1]].concat(), detail, Lead::Line));
        }
        units
    }

    /// When it happened, in the box's words ("2m ago"), at its line's end (a listed row): never
    /// cut, the line before it is.
    pub fn at(mut self, at: Option<impl Into<SharedString>>) -> Self {
        self.at = at.map(Into::into);
        self
    }

    /// Another icon than its tone's (a clock for a limit, a computer for one that's off).
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Drawn in the icon's place as the caller draws it (a spinner, for something under way).
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// What it's about, drawn in the icon's place at the icon's size (a coding agent's mark).
    pub fn mark(mut self, mark: crate::icon::Mark) -> Self {
        self.mark = Some(mark);
        self
    }

    /// Its one muted line: why, or what next.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail = detail.into();
        self.detail = (!detail.trim().is_empty()).then_some(detail);
        self
    }

    /// A listed row's line said whole, on as many lines as it takes: why something failed, which is
    /// no use cut short. A callout's buttons go under its words where both don't fit beside each
    /// other, so that a narrow window never squeezes the words into a column.
    pub fn wraps(mut self) -> Self {
        self.wraps = true;
        self
    }

    pub fn detail_opt(self, detail: Option<impl Into<SharedString>>) -> Self {
        match detail {
            Some(detail) => self.detail(detail),
            None => self,
        }
    }

    /// Its one quiet text action.
    pub fn action(mut self, label: impl Into<SharedString>, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.action = Some((label.into(), Box::new(on_click), false));
        self
    }

    /// Under its words, lined up with them: what it's about (the things it names, how something
    /// under way stands, a box to tick, a row of buttons). Drawn as the caller draws it.
    pub fn below(mut self, element: impl IntoElement) -> Self {
        self.below.push(element.into_any_element());
        self
    }

    /// Its action as the caller draws it (a quiet button of the caller's own, found by the caller's
    /// selector), in the action's place.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }
}

impl RenderOnce for Notice {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let tone = self.tone.color(cx);
        let id = self.id.clone();
        let icon_selector = SharedString::from(format!("{id}-icon"));
        let action_selector = SharedString::from(format!("{id}-action"));
        let listed = self.form == Form::Listed;
        let two_lines = self.detail.is_some() || self.at.is_some();
        // The slot spans both lines vertically. Its glyph starts at the same inset as the heading.
        let slot = if listed { LISTED_GLYPH.pixels() } else { px(16.) };
        let slot_h = match (listed, two_lines) {
            (true, true) => listed_slot(),
            (true, false) => TypeSize::Small.line_height(),
            (false, _) => slot,
        };
        let glyph_size = if listed { LISTED_GLYPH } else { IconSize::Nav };
        let glyph_selector = SharedString::from(format!("{id}-glyph"));
        let glyph = match (self.mark, self.leading) {
            (Some(mark), _) => {
                let mark_selector = SharedString::from(format!("{id}-mark"));
                div().debug_selector(move || mark_selector.to_string()).flex().child(mark.icon_size(glyph_size)).into_any_element()
            }
            (None, Some(leading)) => leading,
            (None, None) => Icon::new(self.icon.unwrap_or_else(|| self.tone.icon())).size(glyph_size).color(tone).into_any_element(),
        };
        let icon = div()
            .debug_selector(move || icon_selector.to_string())
            .flex_none()
            .w(slot)
            .h(slot_h)
            .flex()
            .items_center()
            .justify_center()
            .child(div().debug_selector(move || glyph_selector.to_string()).flex_none().flex().child(glyph));
        let action: Option<AnyElement> = match (self.action, self.trailing) {
            (_, Some(trailing)) => Some(div().flex_none().child(trailing).into_any_element()),
            (Some((label, on_click, disabled)), None) => Some(
                div()
                    .debug_selector(move || action_selector.to_string())
                    .flex_none()
                    .child(Button::new(SharedString::from(format!("{id}-action")), label).ghost().size(ButtonSize::Small).disabled(disabled).on_click(on_click))
                    .into_any_element(),
            ),
            (None, None) => None,
        };
        let words = |part: u32, text: SharedString| match &self.selectable {
            Some(base) => crate::selection::SelectableText::new((self.id.clone(), part as usize), text)
                .selectable(Some(base.unit(&[part]))).into_any_element(),
            None => text.into_any_element(),
        };
        let title = div().text_ui(TypeSize::Small).medium().text_color(c.text).child(words(0, self.title));
        let root = self.id.clone();
        let root_at = self.id.clone();
        let form = self.form;
        let wraps = self.wraps && form == Form::Callout;
        match form {
            Form::Inline | Form::Callout => div()
                .debug_selector(move || root.to_string())
                .w_full()
                .min_w_0()
                .py(INLINE_ROOM)
                .flex()
                .items_start()
                .when(wraps, |d| d.flex_wrap())
                .gap(space::S2)
                // The icon sits on the first line's middle, as the words wrap under it.
                .child(div().flex_none().h(INLINE_LINE).flex().items_center().child(icon))
                .child(
                    div()
                        .flex_1()
                        .map(|d| if wraps { d.min_w(WORDS_BESIDE) } else { d.min_w_0() })
                        .flex()
                        .flex_col()
                        .gap(space::S2)
                        .child(match form {
                            // Standing on its own, its line under its title: a page's notice says
                            // more than one beside a row, and a long line beside its title and
                            // buttons once squeezed the title to a letter's width.
                            Form::Callout => div()
                                .w_full()
                                .min_w_0()
                                .pt(px(1.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(title.w_full().min_w_0())
                                .children(self.detail.map(|detail| div().w_full().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(words(1, detail)))),
                            _ => div()
                                .w_full()
                                .min_w_0()
                                .pt(px(1.))
                                .flex()
                                .flex_wrap()
                                .items_baseline()
                                .gap_x(px(6.))
                                .child(title.flex_none().max_w_full())
                                .children(self.detail.map(|detail| div().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(words(1, detail)))),
                        })
                        .children(self.below),
                )
                .when_some(action, |d, action| d.child(div().flex_none().mt(px(-2.)).when(wraps, |d| d.ml_auto()).child(action)))
                // (A card's side room, so its action ends where the buttons of the cards under it do.)
                .when(form == Form::Callout, |d| d.px(crate::card::CARD_SIDE).py(space::S3).bg(c.card).border_1().border_color(c.border).rounded(radius::POPOVER))
                .into_any_element(),
            Form::Listed => div()
                .debug_selector(move || root.to_string())
                .w_full()
                .min_w_0()
                .px(crate::popover::ROW_SIDE)
                .py(px(7.))
                .rounded(radius::NAV)
                .hover(|d| d.bg(c.hover))
                .flex()
                .items_start()
                .gap(space::S2)
                // What it's about beside both its lines, in one width for every row, so the words of
                // each row start in one place.
                .child(icon)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(title.truncate())
                        // Its one line, cut with "…" before when it happened, which never is.
                        .when(two_lines, |d| {
                            let wraps = self.wraps;
                            // (Said whole, when it happened follows its last word, never broken.)
                            let (detail, at) = match (self.detail, self.at) {
                                (Some(detail), Some(at)) if wraps => (Some(SharedString::from(format!("{detail} ·\u{a0}{}", at.replace(' ', "\u{a0}")))), None),
                                other => other,
                            };
                            let has_detail = detail.is_some();
                            let detail_selector = format!("{root_at}-detail");
                            let at_selector = format!("{root_at}-at");
                            d.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .gap(px(4.))
                                    .text_ui(TypeSize::Caption)
                                    .text_color(c.text_muted)
                                    .children(detail.map(|detail| div().debug_selector(move || detail_selector).min_w_0().flex_shrink_1().when(!wraps, |d| d.truncate()).child(detail)))
                                    .children(at.map(|at| div().debug_selector(move || at_selector).flex_none().child(if has_detail { SharedString::from(format!("· {at}")) } else { at }))),
                            )
                        })
                        .children(self.below),
                )
                .children(action.map(|action| div().flex_none().self_center().child(action)))
                .into_any_element(),
        }
    }
}

/// One of a conversation's notices, for its slot ([`NoticeSlot`]): said as one sentence
/// ([`Notice::said`]), with its own action where it has one.
pub struct Said {
    pub id: SharedString,
    pub tone: Tone,
    pub words: SharedString,
    pub trailing: Option<AnyElement>,
    /// Drawn in its tone's icon's place (a small spinner, for something under way).
    pub leading: Option<AnyElement>,
}

impl Said {
    pub fn new(id: impl Into<SharedString>, tone: Tone, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), tone, words: words.into(), trailing: None, leading: None }
    }

    /// Drawn in its tone's icon's place.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }
}

/// The one place a conversation's warnings and errors are said, over its composer (#5103): its
/// computer not answering, what couldn't go or stop, a read that failed. The most serious first
/// (errors, then warnings, then the rest, each in the order given); the others fold behind "+N",
/// which opens them all. Each goes as soon as whoever said it stops saying it. Found as `{id}`;
/// the fold as `{id}-more`.
#[derive(IntoElement)]
pub struct NoticeSlot {
    id: SharedString,
    notices: Vec<Said>,
    line: bool,
}

impl NoticeSlot {
    pub fn new(id: impl Into<SharedString>, notices: Vec<Said>) -> Self {
        Self { id: id.into(), notices, line: false }
    }

    /// As one muted line in a row's free room (the composer's row, after the +: #5449): the most
    /// serious notice's icon and words, cut short where the row runs out, its action after them,
    /// and "+N" for the rest, said in its tooltip. Nothing floats over what's around it.
    pub fn line(mut self) -> Self {
        self.line = true;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.notices.is_empty()
    }
}

fn rank(tone: Tone) -> u8 {
    match tone {
        Tone::Error => 0,
        Tone::Warning => 1,
        Tone::Info => 2,
        Tone::Success => 3,
    }
}

impl RenderOnce for NoticeSlot {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let root = self.id.clone();
        let mut notices = self.notices;
        notices.sort_by_key(|said| rank(said.tone));
        if self.line {
            return line(root, notices, window, cx).into_any_element();
        }
        let open_state = window.use_keyed_state(SharedString::from(format!("{}-open", self.id)), cx, |_, _| false);
        let open = *open_state.read(cx) && notices.len() > 1;
        let more = notices.len().saturating_sub(1);
        let fold_selector = SharedString::from(format!("{}-more", self.id));
        let fold = (more > 0).then(|| {
            let state = open_state.clone();
            let selector = fold_selector.clone();
            div()
                .debug_selector(move || selector.to_string())
                .flex_none()
                .child(
                    Button::new(fold_selector.clone(), if open { "Show Less".to_owned() } else { format!("+{more}") })
                        .ghost()
                        .size(ButtonSize::Small)
                        .tooltip(if open { "Show only the first" } else { "Show every notice" })
                        .on_click(move |_, _, cx| state.update(cx, |open, cx| {
                            *open = !*open;
                            cx.notify();
                        })),
                )
                .into_any_element()
        });
        let shown = if open { notices.len() } else { notices.len().min(1) };
        let mut rows = Vec::new();
        let mut fold = fold;
        for (at, said) in notices.into_iter().take(shown).enumerate() {
            let notice = Notice::said(said.id, said.tone, said.words);
            let notice = match said.leading {
                Some(leading) => notice.leading(leading),
                None => notice,
            };
            let trailing: Vec<AnyElement> = said.trailing.into_iter().chain(if at == 0 { fold.take() } else { None }).collect();
            let notice = if trailing.is_empty() { notice } else { notice.trailing(div().flex().items_center().gap(space::S1).children(trailing)) };
            rows.push(notice.into_any_element());
        }
        div()
            .debug_selector(move || root.to_string())
            .w_full()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }
}

/// [`NoticeSlot::line`]: `notices`, the most serious first, in one line: one of them, its words in
/// full as you point at them, and "+N", which shows the next in its place (each with its action)
/// and says the others as you point at it. Only the words give way as the row narrows.
fn line(root: SharedString, notices: Vec<Said>, window: &mut Window, cx: &mut App) -> gpui::Div {
    let c = cx.theme().colors.clone();
    let at_state = window.use_keyed_state(SharedString::from(format!("{root}-at")), cx, |_, _| 0usize);
    let at = *at_state.read(cx) % notices.len().max(1);
    let others: Vec<String> = notices.iter().enumerate().filter(|(ix, _)| *ix != at).map(|(_, said)| said.words.to_string()).collect();
    let fold_selector = SharedString::from(format!("{root}-more"));
    let shown = notices.into_iter().nth(at);
    div()
        .debug_selector(move || root.to_string())
        .min_w_0()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .children(shown.map(|said| {
            let (id, tone, words) = (said.id.clone(), said.tone, said.words.clone());
            let icon_selector = SharedString::from(format!("{id}-icon"));
            // (Its action is its own, in it: after its words, which give way first.)
            div()
                .id(SharedString::from(format!("{id}-line")))
                .debug_selector(move || id.to_string())
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .tooltip(move |_, cx| crate::menu::Tooltip::new(words.clone()).build(cx))
                .child(div().debug_selector(move || icon_selector.to_string()).flex_none().flex().items_center().child(match said.leading {
                    Some(leading) => leading,
                    None => Icon::new(tone.icon()).size(IconSize::Nav).color(tone.color(cx)).into_any_element(),
                }))
                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(said.words))
                .children(said.trailing.map(|trailing| div().flex_none().child(trailing)))
        }))
        .children((!others.is_empty()).then(|| {
            let selector = fold_selector.clone();
            let count = others.len();
            div().debug_selector(move || selector.to_string()).flex_none().child(
                Button::new(fold_selector, format!("+{count}"))
                    .ghost()
                    .quiet()
                    .size(ButtonSize::Small)
                    .tooltip(others.join("\n"))
                    .on_click(move |_, _, cx| at_state.update(cx, |at, cx| {
                        *at += 1;
                        cx.notify();
                    })),
            )
        }))
}

/// A computer's state on its name, in its own words ("Off"): muted text after a dot, never a pill.
pub fn on_name(words: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let words = words.into();
    div()
        .debug_selector(|| "computer-state-on-name".into())
        .flex_none()
        .text_ui(TypeSize::Caption)
        .text_color(cx.theme().colors.text_faint)
        .child(SharedString::from(format!("· {words}")))
}
