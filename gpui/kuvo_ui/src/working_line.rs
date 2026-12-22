//! The line under a conversation while its agent works: a mark, a word for what it's doing now, how
//! long that has taken once it's over a minute, and how many steps the turn has taken so far.
//!
//! It's one row of one height from a turn's start to its end: only what's in it changes, so nothing
//! above it moves. What it says and when it may change are the box's (`activity`); this draws it.

use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, ClickEvent, Context, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Task, Window, canvas, div, prelude::FluentBuilder as _, px, svg,
};

use crate::{
    Disclosure,
    bot::{Mark, MarkKind, Shape},
    button::line_focus,
    icon::{provider_mark, provider_mark_color},
    theme::{ActiveTheme, StyledType, TypeSize, radius, scaled, space},
};

/// Whose work it is: what the line's mark is drawn as.
#[derive(Clone, Debug, PartialEq)]
pub enum Worker {
    /// A bot, by its look: its own body becomes the mark.
    Bot { shape: Shape, color: SharedString },
    /// A coding agent or model with no bot, by its provider: its logo, which never bends. It fades
    /// slowly while the agent works, and holds still while it waits for someone.
    Agent(SharedString),
}

impl Worker {
    /// An agent whose provider has no logo here is drawn as a plain grey body.
    fn body(&self) -> Option<(Shape, SharedString)> {
        match self {
            Worker::Bot { shape, color } => Some((*shape, color.clone())),
            Worker::Agent(provider) => provider_mark(provider).is_none().then(|| (Shape::Round, "graphite".into())),
        }
    }
}

/// The mark's square.
const MARK: f32 = 18.;
/// The old word leaves, as the new one comes.
const OUT: f32 = 0.08;
const IN: f32 = 0.16;
/// A logo's slow fade: a turn of it, and its faintest.
const FADE: f32 = 3.2;
const FAINTEST: f32 = 0.5;
/// Between two frames of a loop, and in a window that isn't the active one.
const LOOP_FRAME: f32 = 1. / 24.;
const ASIDE: f32 = 1. / 12.;
const MINUTE: Duration = Duration::from_secs(60);

/// The line's height, whatever it says.
pub fn working_line_height() -> Pixels {
    scaled(px(24.))
}

/// "4 min", "1 h 5 min": none under a minute.
fn age_words(age: Duration) -> Option<String> {
    let minutes = age.as_secs() / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => None,
        (0, m) => Some(format!("{m} min")),
        (h, 0) => Some(format!("{h} h")),
        (h, m) => Some(format!("{h} h {m} min")),
    }
}

/// What the line keeps between two frames.
struct Living {
    mark: Mark,
    kind: MarkKind,
    word: SharedString,
    /// The word before it, while it leaves.
    was: Option<SharedString>,
    swapped: f32,
    /// The logo's fade: how far into its turn, and how strong the fade is.
    fade_t: f32,
    fade: f32,
    last: Instant,
    asked: bool,
    wake: Option<(Instant, Task<()>)>,
}

impl Living {
    fn new(shape: Shape, kind: MarkKind, word: SharedString, now: Instant) -> Living {
        Living { mark: Mark::new(shape, kind), kind, word, was: None, swapped: IN, fade_t: 0., fade: fades(kind), last: now, asked: false, wake: None }
    }

    fn step(&mut self, now: Instant, reduced: bool) {
        let dt = now.saturating_duration_since(self.last).as_secs_f32();
        self.last = now;
        self.mark.set_reduced(reduced);
        if dt > 0. {
            self.mark.step(dt);
        }
        self.swapped += dt;
        self.fade_t = (self.fade_t + dt) % FADE;
        let to = fades(self.kind);
        self.fade = if reduced { to } else { self.fade + (to - self.fade) * (1. - (-dt / 0.1).exp()) };
        if reduced || self.swapped >= IN {
            self.was = None;
        }
    }

    fn say(&mut self, shape: Shape, kind: MarkKind, word: SharedString, reduced: bool) {
        if self.mark.shape() != shape {
            self.mark = Mark::new(shape, kind);
            self.mark.set_reduced(reduced);
        }
        self.mark.set(kind);
        self.kind = kind;
        if self.word != word {
            let was = std::mem::replace(&mut self.word, word);
            self.was = (!reduced).then_some(was);
            self.swapped = if reduced { IN } else { 0. };
        }
    }

    /// How there the logo is.
    fn logo(&self, reduced: bool) -> f32 {
        if reduced {
            return 1.;
        }
        let dip = (1. - (TAU * self.fade_t / FADE).cos()) / 2.;
        1. - (1. - FAINTEST) * dip * self.fade
    }

    fn next_frame_in(&self, body: bool, reduced: bool) -> f32 {
        if reduced {
            return f32::INFINITY;
        }
        if self.swapped < IN {
            return 0.;
        }
        match body {
            true => self.mark.next_frame_in(),
            false if fades(self.kind) > 0. || self.fade > 0.01 => LOOP_FRAME,
            false => f32::INFINITY,
        }
    }
}

/// A logo fades while its agent is at it, not while it waits on someone.
fn fades(kind: MarkKind) -> f32 {
    f32::from(u8::from(matches!(kind, MarkKind::Think | MarkKind::Look | MarkKind::Make)))
}

fn again(line: &Entity<Living>, wait: f32, window: &mut Window, cx: &mut App) {
    if wait == 0. {
        let asked = line.update(cx, |line, _| std::mem::replace(&mut line.asked, true));
        if !asked {
            let line = line.downgrade();
            window.on_next_frame(move |_, cx| {
                line.update(cx, |line, cx| {
                    line.asked = false;
                    cx.notify();
                })
                .ok();
            });
        }
        return;
    }
    if !wait.is_finite() {
        return;
    }
    line.update(cx, |line, cx: &mut Context<Living>| {
        let due = cx.background_executor().now() + Duration::from_secs_f32(wait);
        if line.wake.as_ref().is_some_and(|(at, _)| *at <= due) {
            return;
        }
        let task = cx.spawn(async move |line, cx| {
            cx.background_executor().timer(Duration::from_secs_f32(wait)).await;
            line.update(cx, |line, cx| {
                line.wake = None;
                cx.notify();
            })
            .ok();
        });
        line.wake = Some((due, task));
    });
}

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// How many steps a turn took ("8 steps ›"), which opens them right above it. None where it isn't known how many:
/// it says only "Steps".
#[derive(IntoElement)]
pub struct StepCount {
    id: ElementId,
    words: SharedString,
    open: bool,
    on_click: Option<OnClick>,
}

impl StepCount {
    pub fn new(id: impl Into<ElementId>, count: Option<usize>, open: bool) -> Self {
        Self { id: id.into(), words: Self::words(count), open, on_click: None }
    }

    pub fn on_click(mut self, click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(click));
        self
    }

    /// Its words, where what it opens to isn't steps ("Thought").
    pub fn saying(mut self, words: impl Into<SharedString>) -> Self {
        self.words = words.into();
        self
    }

    fn words(count: Option<usize>) -> SharedString {
        match count {
            None => "Steps".into(),
            Some(1) => "1 step".into(),
            Some(count) => format!("{count} steps").into(),
        }
    }
}

impl RenderOnce for StepCount {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let words = self.words;
        let (accent, wash) = (c.accent, c.hover);
        div()
            .id(self.id)
            .debug_selector(move || selector)
            .role(Role::Button)
            .aria_label(words.clone())
            .aria_expanded(self.open)
            .flex_none()
            .h(working_line_height())
            .flex()
            .items_center()
            .gap(space::S0_5)
            .text_ui(TypeSize::Small)
            .text_color(c.text_faint)
            .child(words)
            .child(Disclosure::new(self.open).above())
            .when_some(self.on_click, |d, click| {
                d.cursor_pointer()
                    // (Room for the keyboard's edge around the words, which stay in line.)
                    .mx(-space::S1)
                    .px(space::S1)
                    .rounded(radius::SMALL)
                    .tab_index(0)
                    .hover(|s| s.opacity(0.8))
                    .focus_visible(move |s| line_focus(s, accent, wash))
                    // (A press leaves the keyboard where it was, as `Button::keeps_focus`.)
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |event, window, cx| click(event, window, cx))
            })
    }
}

/// The line: see the module.
#[derive(IntoElement)]
pub struct WorkingLine {
    id: ElementId,
    worker: Worker,
    kind: MarkKind,
    word: SharedString,
    since: Option<Instant>,
    steps: Option<StepCount>,
}

impl WorkingLine {
    pub fn new(id: impl Into<ElementId>, worker: Worker, kind: MarkKind, word: impl Into<SharedString>) -> Self {
        Self { id: id.into(), worker, kind, word: word.into(), since: None, steps: None }
    }

    /// When what it says began, by the app's clock: said once it's a minute ago.
    pub fn since(mut self, since: Option<Instant>) -> Self {
        self.since = since;
        self
    }

    /// The turn's steps so far, at the line's end.
    pub fn steps(mut self, steps: Option<StepCount>) -> Self {
        self.steps = steps;
        self
    }
}

impl RenderOnce for WorkingLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let reduced = cx.reduce_motion();
        let body = self.worker.body();
        let shape = body.as_ref().map_or(Shape::Round, |(shape, _)| *shape);
        let (kind, word) = (self.kind, self.word);
        let first = word.clone();
        let line = window.use_keyed_state(self.id.clone(), cx, move |_, _| Living::new(shape, kind, first, now));
        let (mark, was, swapped, logo, wait) = line.update(cx, |line, _| {
            line.step(now, reduced);
            line.say(shape, kind, word.clone(), reduced);
            (line.mark.clone(), line.was.clone(), line.swapped, line.logo(reduced), line.next_frame_in(body.is_some(), reduced))
        });
        // (Its age goes up by the minute.)
        let age = self.since.map(|since| now.saturating_duration_since(since));
        let minute = age.map_or(f32::INFINITY, |age| (MINUTE - Duration::from_nanos((age.as_nanos() % MINUTE.as_nanos()) as u64)).as_secs_f32() + 0.001);
        let age = age.and_then(age_words);
        let wait = wait.min(minute);
        let wait = if wait == LOOP_FRAME && !window.is_window_active() { ASIDE } else { wait };

        let c = &cx.theme().colors;
        let you = kind == MarkKind::You;
        let mut said = word.to_string();
        if let Some(age) = &age {
            said.push(' ');
            said.push_str(age);
        }
        let drawn: gpui::AnyElement = match (&body, &self.worker) {
            (None, Worker::Agent(provider)) => {
                let color = match kind {
                    MarkKind::Unknown => c.text_faint,
                    _ => provider_mark_color(provider).unwrap_or(c.text),
                };
                let path = provider_mark(provider).map_or("", |(_, path)| path);
                svg().path(path).size(scaled(px(MARK - 1.))).flex_none().text_color(color).opacity(logo).into_any_element()
            }
            _ => div().into_any_element(),
        };
        let color = body.map(|(_, color)| color);
        let painted = line.clone();
        let mark = div().relative().flex_none().size(scaled(px(MARK))).flex().items_center().justify_center().child(drawn).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    // (Scrolled out of sight, nothing moves until it's back.)
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    if let Some(color) = &color {
                        let tone = cx.theme().colors.art.bot;
                        mark.paint(bounds, color, &tone, window);
                    }
                    again(&painted, wait, window, cx);
                },
            )
            .absolute()
            .inset_0(),
        );
        let coming = if was.is_some() { (swapped / IN).clamp(0., 1.) } else { 1. };
        let going = (1. - swapped / OUT).clamp(0., 1.);
        let selector = self.id.to_string();
        div()
            .id((self.id, "line"))
            .debug_selector(move || selector)
            .role(Role::Status)
            .aria_label(said)
            .w_full()
            .min_w_0()
            .h(working_line_height())
            .flex_none()
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(mark)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(div().debug_selector(|| "working-word".into()).min_w_0().truncate().opacity(coming).when(you, |d| d.medium().text_color(c.text)).child(word))
                    .children(age.map(|age| div().debug_selector(|| "working-age".into()).flex_none().opacity(coming).text_color(c.text_faint).child(age)))
                    .children(was.filter(|_| going > 0.).map(|was| div().absolute().left_0().top_0().bottom_0().right_0().truncate().opacity(going).child(was))),
            )
            .children(self.steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Appearance, Theme};
    use gpui::{Render, TestAppContext, VisualTestContext, size};
    use std::cell::Cell;

    /// The line in a window, as a conversation holds it, and how often it was drawn.
    struct Page {
        worker: Worker,
        kind: MarkKind,
        word: &'static str,
        since: Option<Instant>,
        steps: Option<usize>,
        drawn: Rc<Cell<usize>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn.set(self.drawn.get() + 1);
            div().w(px(500.)).child(
                WorkingLine::new("working", self.worker.clone(), self.kind, self.word)
                    .since(self.since)
                    .steps(self.steps.map(|steps| StepCount::new("steps", Some(steps), false))),
            )
        }
    }

    fn page(worker: Worker, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext, Rc<Cell<usize>>) {
        cx.update(|cx| cx.set_global(Theme::new(Appearance::Light)));
        let drawn = Rc::new(Cell::new(0));
        let (page, cx) = cx.add_window_view(|_, _| Page { worker, kind: MarkKind::Think, word: "Reasoning", since: None, steps: None, drawn: drawn.clone() });
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        (page, cx, drawn)
    }

    fn bot() -> Worker {
        Worker::Bot { shape: Shape::Round, color: "coral".into() }
    }

    /// Lets `seconds` pass as a 60 Hz window would, and says how many frames were drawn.
    fn pass(seconds: f32, drawn: &Rc<Cell<usize>>, cx: &mut VisualTestContext) -> usize {
        let before = drawn.get();
        for _ in 0..(seconds * 60.) as usize {
            cx.executor().advance_clock(Duration::from_micros(16_667));
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        drawn.get() - before
    }

    #[test]
    fn a_phases_age_is_said_by_the_minute() {
        let said = |s| age_words(Duration::from_secs(s));
        assert_eq!(said(59), None);
        assert_eq!(said(60).as_deref(), Some("1 min"));
        assert_eq!(said(299).as_deref(), Some("4 min"));
        assert_eq!(said(3600).as_deref(), Some("1 h"));
        assert_eq!(said(3900).as_deref(), Some("1 h 5 min"));
    }

    #[gpui::test]
    fn its_height_is_the_same_whatever_it_says(cx: &mut TestAppContext) {
        let (page, cx, drawn) = page(bot(), cx);
        let line = cx.debug_bounds("working").unwrap();
        assert_eq!(line.size.height, working_line_height());
        for (kind, word, steps) in [(MarkKind::Make, "Running a command", None), (MarkKind::Look, "Reading", Some(1)), (MarkKind::You, "Waiting on you", Some(12))] {
            page.update(cx, |page, cx| {
                (page.kind, page.word, page.steps) = (kind, word, steps);
                cx.notify();
            });
            pass(0.1, &drawn, cx);
            assert_eq!(cx.debug_bounds("working").unwrap(), line, "{word}, halfway through the change");
            pass(1., &drawn, cx);
            assert_eq!(cx.debug_bounds("working").unwrap(), line, "{word}");
        }
        let (word, steps) = (cx.debug_bounds("working-word").unwrap(), cx.debug_bounds("steps").unwrap());
        assert!(word.right() < steps.left() && (steps.right() - line.right()).abs() < px(1.), "the count sits at the line's end");
    }

    #[gpui::test]
    fn a_minute_later_it_says_how_long(cx: &mut TestAppContext) {
        let (page, cx, drawn) = page(bot(), cx);
        page.update(cx, |page, cx| {
            (page.kind, page.word) = (MarkKind::Unknown, "No word from Codex for 2 min");
            page.since = Some(cx.background_executor().now());
            cx.notify();
        });
        pass(1.5, &drawn, cx);
        assert!(cx.debug_bounds("working-age").is_none());
        cx.executor().advance_clock(Duration::from_secs(61));
        cx.run_until_parked();
        assert!(cx.debug_bounds("working-age").is_some(), "it wakes for its minute, though nothing else moves");
    }

    #[gpui::test]
    fn it_draws_only_as_often_as_it_moves(cx: &mut TestAppContext) {
        for worker in [bot(), Worker::Agent("claude-code".into())] {
            let (page, cx, drawn) = page(worker.clone(), cx);
            pass(1.5, &drawn, cx);
            let looping = pass(4., &drawn, cx);
            assert!((40..=110).contains(&looping), "{worker:?} loops at 24 frames a second or less: {looping} in 4 s");
            page.update(cx, |page, cx| {
                (page.kind, page.word) = (MarkKind::Unknown, "Atlas is offline");
                cx.notify();
            });
            pass(1.5, &drawn, cx);
            assert_eq!(pass(4., &drawn, cx), 0, "{worker:?} is still when no one can say");
        }
    }

    #[gpui::test]
    fn reduce_motion_draws_it_once(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        for worker in [bot(), Worker::Agent("codex-cli".into())] {
            let (page, cx, drawn) = page(worker, cx);
            assert_eq!(pass(3., &drawn, cx), 0);
            let before = drawn.get();
            page.update(cx, |page, cx| {
                (page.kind, page.word) = (MarkKind::Make, "Editing");
                cx.notify();
            });
            pass(3., &drawn, cx);
            assert_eq!(drawn.get() - before, 1, "the new word and mark, at once");
        }
    }
}
