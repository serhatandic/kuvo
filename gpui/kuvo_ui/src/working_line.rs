//! The line under a conversation while its agent works: whose work it is, what its last step does or
//! did, how long that has been once it's worth saying, and in a session how many steps the turn has
//! taken so far.
//!
//! It's one row of one height from a turn's start to its end: only what's in it changes, so nothing
//! above it moves. Nothing in it loops: the face or the logo nods once when a step finishes, and at
//! rest no frame is asked for. What it says and when it may change are the box's (`activity.line`);
//! this draws it.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, ClickEvent, Context, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Task, Window, canvas, div, prelude::FluentBuilder as _, px, relative, svg,
};

use crate::{
    Disclosure,
    bot::{Face, Look, Material, Nod, Shape, Wears},
    button::line_focus,
    icon::{mark_color, provider_mark},
    path::text_width,
    theme::{ActiveTheme, StyledType, TypeSize, radius, scaled, space},
};

/// Whose work it is: what the line leads with.
#[derive(Clone, Debug, PartialEq)]
pub enum Worker {
    /// A bot, by its look: its own face.
    Bot { shape: Shape, color: SharedString, material: Material },
    /// A coding agent or model with no bot, by its provider: its logo, which nods too.
    Agent(SharedString),
}

impl Worker {
    /// Only a bot has a face. An agent without a known mark leaves its space empty.
    pub(crate) fn body(&self) -> Option<Wears<'_>> {
        match self {
            Worker::Bot { shape, color, material } => Some(Wears { shape: *shape, color, material: *material }),
            Worker::Agent(_) => None,
        }
    }
}

/// What the line says: a step's words, and what follows them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineWords {
    /// Which step they're about: the same one's words only turn from doing to done.
    pub step: SharedString,
    /// "Running", then "Ran".
    pub verb: SharedString,
    /// "the tests".
    pub object: SharedString,
    /// Whether it still goes on.
    pub running: bool,
    /// The verb stands out from what follows it: it says who is waited for.
    pub strong: bool,
    /// Said after them at once ("failed").
    pub note: Option<SharedString>,
    /// Said after them, in the note's place, once it has been a while.
    pub timed: Option<Timed>,
}

/// "thinking 20 s".
#[derive(Clone, Debug, PartialEq)]
pub struct Timed {
    /// The words, the time where their braces are ("thinking {}").
    pub words: SharedString,
    pub since: Instant,
    /// How long it has to have been to be said.
    pub from: Duration,
}

impl LineWords {
    /// Words about no step in particular.
    pub fn plain(words: impl Into<SharedString>) -> Self {
        Self { object: words.into(), ..Self::default() }
    }

    fn whole(&self) -> String {
        match (self.verb.is_empty(), self.object.is_empty()) {
            (false, false) => format!("{} {}", self.verb, self.object),
            _ => format!("{}{}", self.verb, self.object),
        }
    }

    /// What follows them `now`, and when that changes next.
    fn after(&self, now: Instant) -> (Option<SharedString>, Duration) {
        let Some(timed) = &self.timed else { return (self.note.clone(), Duration::MAX) };
        let been = now.saturating_duration_since(timed.since);
        if been < timed.from {
            return (self.note.clone(), timed.from - been);
        }
        let (time, next) = long(been);
        (Some(timed.words.replace("{}", &time).into()), next)
    }
}

/// How long it has been, and how soon that's another time: "20 s", "3 min 5 s", "1 h 5 min 12 s". It
/// counts every second, however long it has been: a time that stands still looks stuck.
fn long(been: Duration) -> (String, Duration) {
    let seconds = been.as_secs();
    let words = match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, minutes, seconds) => format!("{hours} h {minutes} min {seconds} s"),
    };
    (words, Duration::from_secs(seconds + 1) - been)
}

/// A bot's face, its gap to the words, and a logo's square and gap.
pub(crate) const FACE: f32 = 20.;
pub(crate) const FACE_GAP: f32 = 10.;
const LOGO: f32 = 18.;
/// How far down a logo nods.
const DIP: f32 = 2.;
/// The old words leave, and the new come a little after them.
const OUT: f32 = 0.08;
const WAITS: f32 = 0.06;
const IN: f32 = 0.14;
/// The same step's verb fades from one tense to the other as its object slides to its new place.
const TURN: f32 = 0.16;
const SLIDE: f32 = 0.22;

/// The line's height, whatever it says.
pub fn working_line_height() -> Pixels {
    scaled(px(24.))
}

/// How the words now shown came.
#[derive(Clone, Debug)]
enum Came {
    /// At once.
    Set,
    /// Another step's, in the place of these.
    Swapped(LineWords),
    /// The same step's: only its verb is another, and its object was this much further along.
    Turned(LineWords, Pixels),
}

/// What the line keeps between two frames.
struct Living {
    face: Face,
    /// A logo's nod.
    dip: Nod,
    words: LineWords,
    came: Came,
    /// How long ago the words changed, and what follows them came (s).
    changed: f32,
    followed: f32,
    follows: bool,
    nods: u32,
    last: Instant,
    asked: bool,
    wake: Option<(Instant, Task<()>)>,
}

impl Living {
    fn new(look: Look, words: LineWords, nods: u32, now: Instant) -> Living {
        let follows = words.after(now).0.is_some();
        Living {
            face: Face::new(look), dip: Nod::default(), words, came: Came::Set, changed: f32::MAX, followed: f32::MAX, follows, nods, last: now, asked: false, wake: None,
        }
    }

    fn step(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f32();
        self.last = now;
        self.face.step(dt);
        self.dip.step(dt);
        self.changed += dt;
        self.followed += dt;
        let over = match self.came {
            Came::Set => return,
            Came::Swapped(_) => WAITS + IN,
            Came::Turned(..) => SLIDE,
        };
        if self.changed >= over {
            self.came = Came::Set;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn say(&mut self, look: Look, words: LineWords, nods: u32, follows: bool, quiet: bool, reduced: bool, cx: &App) {
        self.face.look(look);
        // (Fewer: another turn's.)
        if nods > self.nods && !quiet {
            self.face.nod.begin();
            self.dip.begin();
        }
        self.nods = nods;
        if follows != self.follows {
            self.follows = follows;
            self.followed = 0.;
        }
        let same = self.words.verb == words.verb && self.words.object == words.object;
        let was = std::mem::replace(&mut self.words, words);
        if !same {
            self.changed = 0.;
            self.came = if was.step == self.words.step && was.object == self.words.object && !was.verb.is_empty() && !self.words.verb.is_empty() {
                let wide = |words: &LineWords| if words.object.is_empty() { px(0.) } else { text_width(&format!("{} ", words.verb), TypeSize::Small.size(), cx) };
                let further = wide(&was) - wide(&self.words);
                Came::Turned(was, further)
            } else {
                Came::Swapped(was)
            };
        }
        if reduced {
            self.face.snap();
            self.dip.stop();
            self.came = Came::Set;
            self.followed = f32::MAX;
        }
    }

    fn moves(&self, body: bool) -> bool {
        let leads = if body { self.face.moves() } else { self.dip.moves() };
        leads || !matches!(self.came, Came::Set) || self.follows && self.followed < TURN
    }
}

/// Draws the line again at the next frame while it `moves`, else only once `wait` has passed.
fn again(line: &Entity<Living>, moves: bool, wait: Duration, window: &mut Window, cx: &mut App) {
    if moves {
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
    line.update(cx, |line, cx: &mut Context<Living>| {
        let Some(due) = cx.background_executor().now().checked_add(wait).filter(|_| wait != Duration::MAX) else {
            line.wake = None;
            return;
        };
        if line.wake.as_ref().is_some_and(|(at, _)| *at == due) {
            return;
        }
        let task = cx.spawn(async move |line, cx| {
            cx.background_executor().timer(wait).await;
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

    pub fn words(count: Option<usize>) -> SharedString {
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
    name: Option<SharedString>,
    why: Option<SharedString>,
    look: Look,
    words: LineWords,
    nods: u32,
    steps: Option<StepCount>,
    face: Option<Pixels>,
}

impl WorkingLine {
    pub fn new(id: impl Into<ElementId>, worker: Worker, look: Look, words: LineWords) -> Self {
        Self { id: id.into(), worker, name: None, why: None, look, words, nods: 0, steps: None, face: None }
    }

    /// Its face or logo is `size`, and its words a [`space::S2`] after it: as the rows it's among
    /// have theirs, where several speak.
    pub fn face(mut self, size: Pixels) -> Self {
        self.face = Some(size);
        self
    }

    /// Who it is, before the words: where several may speak. It stays as they change.
    pub fn named(mut self, name: Option<SharedString>) -> Self {
        self.name = name;
        self
    }

    /// It works for somebody else, so no answer comes here: a quiet line, small and grey, that says
    /// why it works ("Working for Neon") and then its step. The face is at its work and never nods.
    /// It all stands where the usual line has it, so either can take the other's place.
    pub fn quiet(mut self, why: Option<SharedString>) -> Self {
        self.why = why;
        self
    }

    /// How many times the turn has nodded: one more, and it nods.
    pub fn nods(mut self, nods: u32) -> Self {
        self.nods = nods;
        self
    }

    /// The turn's steps so far, at the line's end: a session's.
    pub fn steps(mut self, steps: Option<StepCount>) -> Self {
        self.steps = steps;
        self
    }
}

impl RenderOnce for WorkingLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let reduced = cx.reduce_motion();
        let body = self.worker.body().is_some();
        let worker = self.worker.clone();
        let quiet = self.why.is_some();
        let look = if quiet && self.look != Look::Shut { Look::Work } else { self.look };
        let (mut words, nods) = (self.words, self.nods);
        if quiet {
            // (A time that counts draws the eye to what nobody waits for.)
            words.timed = None;
        }
        let (after, wait) = words.after(now);
        let first = words.clone();
        let line = window.use_keyed_state(self.id.clone(), cx, move |_, _| Living::new(look, first, nods, now));
        let (face, dip, came, changed, followed, moves) = line.update(cx, |line, cx| {
            line.step(now);
            line.say(look, words.clone(), nods, after.is_some(), quiet, reduced, cx);
            (line.face.clone(), line.dip.depth(), line.came.clone(), line.changed, line.followed, line.moves(body))
        });

        let c = &cx.theme().colors;
        let you = look == Look::You;
        let mut said = self.name.iter().map(|name| format!("{name} · ")).collect::<String>() + &words.whole();
        if let Some(note) = &words.note {
            said.push_str(", ");
            said.push_str(note);
        }
        // (Said once, not again at each step.)
        if let Some(why) = &self.why {
            said = why.to_string();
        }
        let (square, drawn, gap) = match self.face {
            Some(size) => (size, size, space::S2),
            None if body => (scaled(px(FACE)), scaled(px(FACE)), scaled(px(FACE_GAP))),
            None => (scaled(px(LOGO)), scaled(px(LOGO - 1.)), space::S2),
        };
        let logo = match &self.worker {
            Worker::Agent(provider) => provider_mark(provider).map(|(service, path)| {
                let color = if look == Look::Shut { c.text_faint } else { mark_color(service).unwrap_or(c.text) };
                svg().path(path).debug_selector(|| format!("working-mark-{service}"))
                    .size(drawn).flex_none().relative().top(scaled(px(DIP * dip))).text_color(color)
            }),
            Worker::Bot { .. } => None,
        };
        let painted = line.clone();
        let leads = div()
            .debug_selector(|| if body { "working-face".into() } else { "working-agent".into() })
            .relative().flex_none().size(square).flex().items_center().justify_center().children(logo);
        let leads = leads.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    // (Scrolled out of sight, nothing moves until it's back.)
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return;
                    }
                    if let Some(wears) = worker.body() {
                        face.paint(bounds, wears, window, cx);
                    }
                    again(&painted, moves, wait, window, cx);
                },
            )
            .absolute()
            .inset_0(),
        );

        let part = |from: f32, takes: f32| ((changed - from) / takes).clamp(0., 1.);
        let going = 1. - part(0., OUT);
        let color = |words: &LineWords| if quiet { c.text_faint } else if words.running || you { c.text } else { c.text_muted };
        // (Words that leave lie under the new ones, and take no room.)
        let left = |words: SharedString, color| {
            div().absolute().inset_0().flex().items_center().opacity(going).text_color(color).child(div().min_w_0().truncate().child(words))
        };
        let (verb_in, object_in, further, was) = match &came {
            Came::Set => (1., 1., px(0.), None),
            Came::Swapped(was) => (part(WAITS, IN), part(WAITS, IN), px(0.), Some(left(was.whole().into(), color(was)))),
            Came::Turned(was, further) => {
                let to_go = (1. - part(0., SLIDE)).powi(3);
                (part(0., TURN), 1., *further * to_go, Some(left(was.verb.clone(), color(was))))
            }
        };
        let text = if quiet { TypeSize::Caption } else { TypeSize::Small };
        let both = !words.verb.is_empty() && !words.object.is_empty();
        let shown = div()
            .debug_selector(|| "working-word".into())
            .min_w_0()
            .flex()
            .items_center()
            .text_color(color(&words))
            .when(you && !quiet, |d| d.medium())
            .when(!words.verb.is_empty(), |d| {
                // (A space, less what its box is rounded up by.)
                d.child(div().when(both, |d| d.flex_none().pr(text_width(" ", text.size(), cx) - px(0.5))).when(!both, |d| d.min_w_0().truncate()).when(words.strong && !quiet, |d| d.text_color(c.text)).opacity(verb_in).child(words.verb.clone()))
            })
            .when(!words.object.is_empty(), |d| d.child(div().min_w_0().truncate().relative().left(further).opacity(object_in).child(words.object.clone())));
        let after = after.map(|after| {
            div()
                .debug_selector(|| "working-after".into())
                .flex_none()
                .tabular()
                .opacity((followed / TURN).clamp(0., 1.))
                .text_color(if words.note.is_some() && look != Look::Shut && !quiet { c.text_muted } else { c.text_faint })
                .child(SharedString::from(format!("· {after}")))
        });
        let says = !words.verb.is_empty() || !words.object.is_empty();
        let step = div().relative().flex_1().min_w_0().h_full().flex().items_center().gap(space::S1_5).child(shown).children(after).children(was);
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
            .gap(gap)
            .text_ui(text)
            .text_color(c.text_muted)
            .child(leads)
            .children(self.name.map(|name| {
                div()
                    .flex_none()
                    .max_w(relative(0.4))
                    .flex()
                    // (The row's own gap is the leading mark's: here it's as wide as before the dot.)
                    .mr(space::S1_5 - gap)
                    .gap(space::S1_5)
                    .child(div().min_w_0().truncate().text_color(c.text).child(name))
                    .child(div().flex_none().text_color(c.text_faint).child("·"))
            }))
            .child(match self.why {
                None => step,
                // (The step gives way first, its dot with it.)
                Some(why) => div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(div().debug_selector(|| "working-why".into()).flex_none().max_w_full().truncate().child(why))
                    .when(says, |d| d.child(
                        div().flex_1().min_w_0().h_full().overflow_hidden().flex().items_center().gap(space::S1_5)
                            .child(div().flex_none().text_color(c.text_faint).child("·"))
                            .child(step),
                    )),
            })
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
        look: Look,
        words: LineWords,
        nods: u32,
        steps: Option<usize>,
        why: Option<SharedString>,
        drawn: Rc<Cell<usize>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn.set(self.drawn.get() + 1);
            div().w(px(500.)).child(
                WorkingLine::new("working", self.worker.clone(), self.look, self.words.clone())
                    .quiet(self.why.clone())
                    .nods(self.nods)
                    .steps(self.steps.map(|steps| StepCount::new("steps", Some(steps), false))),
            )
        }
    }

    fn says(step: &'static str, verb: &'static str, object: &'static str, running: bool) -> LineWords {
        LineWords { step: step.into(), verb: verb.into(), object: object.into(), running, ..LineWords::default() }
    }

    fn page(worker: Worker, cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext, Rc<Cell<usize>>) {
        cx.update(|cx| cx.set_global(Theme::new(Appearance::Light)));
        let drawn = Rc::new(Cell::new(0));
        let words = says("a", "Running", "the tests", true);
        let (page, cx) = cx.add_window_view(|_, _| Page { worker, look: Look::Work, words, nods: 0, steps: None, why: None, drawn: drawn.clone() });
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        (page, cx, drawn)
    }

    fn bot() -> Worker {
        Worker::Bot { shape: Shape::Round, color: "coral".into(), material: Material::Flat }
    }

    #[test]
    fn only_bots_have_faces_even_before_the_model_is_known() {
        assert!(bot().body().is_some());
        for provider in ["", "new-provider", "codex-cli", "claude-code@work"] {
            assert!(Worker::Agent(provider.into()).body().is_none(), "{provider:?} drew a bot face");
        }
    }

    fn change(page: &Entity<Page>, cx: &mut VisualTestContext, how: impl FnOnce(&mut Page)) {
        page.update(cx, |page, cx| {
            how(page);
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_unread_or_unknown_provider_keeps_the_marks_place(cx: &mut TestAppContext) {
        let (page, cx, _) = page(Worker::Agent("".into()), cx);
        let words = cx.debug_bounds("working-word").unwrap();
        for provider in ["new-provider", "codex-cli@work", "", "claude-code"] {
            change(&page, cx, |page| page.worker = Worker::Agent(provider.into()));
            assert_eq!(cx.debug_bounds("working-word"), Some(words));
            assert!(cx.debug_bounds("working-face").is_none());
            assert_eq!(cx.debug_bounds("working-mark-codex").is_some(), provider == "codex-cli@work");
            assert_eq!(cx.debug_bounds("working-mark-claude").is_some(), provider == "claude-code");
        }
        change(&page, cx, |page| page.worker = bot());
        assert!(cx.debug_bounds("working-face").is_some());
        assert!(cx.debug_bounds("working-mark-claude").is_none());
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
    fn a_time_is_said_from_ten_seconds_and_counts_every_second() {
        let start = Instant::now();
        let words = LineWords { timed: Some(Timed { words: "thinking {}".into(), since: start, from: Duration::from_secs(10) }), ..LineWords::plain("Ran the tests") };
        let said = |s| words.after(start + Duration::from_secs(s)).0;
        assert_eq!([said(9), said(10), said(29), said(59)], [None, Some("thinking 10 s".into()), Some("thinking 29 s".into()), Some("thinking 59 s".into())]);
        assert_eq!([said(60), said(299), said(3600), said(3912)].map(Option::unwrap), ["thinking 1 min 0 s", "thinking 4 min 59 s", "thinking 1 h 0 min 0 s", "thinking 1 h 5 min 12 s"]);
        assert_eq!(words.after(start + Duration::from_millis(25_400)).1, Duration::from_millis(600), "and looks again only then");
    }

    /// Its verb and what it's done to are two boxes that read as one sentence, at every text size.
    #[gpui::test]
    fn its_words_stand_a_space_apart(cx: &mut TestAppContext) {
        let (page, cx, _) = page(bot(), cx);
        for size in crate::theme::TextSize::ALL {
            cx.update(|_, cx| crate::theme::TextSize::set(size, cx));
            change(&page, cx, |_| ());
            let sentence = cx.update(|_, cx| text_width("Running the tests", TypeSize::Small.size(), cx));
            let drawn = cx.debug_bounds("working-word").unwrap().size.width;
            assert!((drawn - sentence).abs() <= px(1.), "{drawn:?} for {sentence:?}");
        }
    }

    #[gpui::test]
    fn its_height_and_its_words_place_are_the_same_whatever_it_says(cx: &mut TestAppContext) {
        let (page, cx, drawn) = page(bot(), cx);
        let (line, word) = (cx.debug_bounds("working").unwrap(), cx.debug_bounds("working-word").unwrap());
        assert_eq!(line.size.height, working_line_height());
        let long = "Update the relay so a computer that was away for a week gets every message it missed, in order, once";
        for (look, words, steps) in [
            (Look::Work, says("a", "Ran", "the tests", false), Some(1)),
            (Look::You, LineWords::plain("Needs your answer"), Some(1)),
            (Look::Work, LineWords { note: Some("failed".into()), ..says("b", "Waiting for a subagent:", long, false) }, Some(12)),
            (Look::Shut, LineWords { note: Some("no word for 2 min".into()), ..says("b", "Ran", "the tests", false) }, Some(12)),
        ] {
            change(&page, cx, |page| (page.look, page.words, page.steps) = (look, words.clone(), steps));
            pass(0.1, &drawn, cx);
            assert_eq!(cx.debug_bounds("working").unwrap(), line, "{words:?}, halfway through the change");
            pass(1., &drawn, cx);
            assert_eq!(cx.debug_bounds("working").unwrap(), line, "{words:?}");
            assert_eq!(cx.debug_bounds("working-word").unwrap().left(), word.left());
            if let Some(after) = cx.debug_bounds("working-after") {
                assert!(after.right() <= cx.debug_bounds("steps").unwrap().left(), "words that don't fit give way to what follows them");
            }
        }
        let (word, steps) = (cx.debug_bounds("working-word").unwrap(), cx.debug_bounds("steps").unwrap());
        assert!(word.right() < steps.left() && (steps.right() - line.right()).abs() < px(1.), "the count sits at the line's end");
    }

    /// A quiet line and the usual one take each other's place: one height, their words from one edge.
    /// The step is cut before why it works is, and a step that finishes costs a quiet one no frame,
    /// but those its words turn in.
    #[gpui::test]
    fn a_quiet_line_takes_the_usual_ones_place_and_says_why_first(cx: &mut TestAppContext) {
        let (page, cx, drawn) = page(bot(), cx);
        let (line, word, face) = (cx.debug_bounds("working").unwrap(), cx.debug_bounds("working-word").unwrap(), cx.debug_bounds("working-face"));
        change(&page, cx, |page| page.why = Some("Working for Neon".into()));
        assert_eq!(cx.debug_bounds("working-face"), face);
        let why = cx.debug_bounds("working-why").unwrap();
        assert_eq!((cx.debug_bounds("working").unwrap(), why.left()), (line, word.left()));
        assert!(cx.debug_bounds("working-word").unwrap().left() > why.right(), "its step after it");
        pass(1., &drawn, cx);
        for look in [Look::Think, Look::You, Look::Rest] {
            change(&page, cx, |page| (page.look, page.nods) = (look, page.nods + 1));
            assert_eq!(pass(2., &drawn, cx), 0, "its face keeps still: {look:?}");
        }
        change(&page, cx, |page| page.look = Look::Work);

        let long = "Update the relay so a computer that was away for a week gets every message it missed, in order, once";
        change(&page, cx, |page| page.words = says("b", "Running", long, true));
        pass(1., &drawn, cx);
        assert_eq!(cx.debug_bounds("working-why"), Some(why), "why is whole");
        assert!(cx.debug_bounds("working-word").unwrap().right() <= line.right());
        change(&page, cx, |page| page.why = Some(long.into()));
        assert!(cx.debug_bounds("working-why").unwrap().right() <= line.right());
        assert_eq!(cx.debug_bounds("working").unwrap(), line);
        change(&page, cx, |page| page.words = LineWords::default());
        assert_eq!(cx.debug_bounds("working").unwrap(), line);

        change(&page, cx, |page| (page.why, page.words) = (None, says("c", "Running", "the tests", true)));
        assert_eq!((cx.debug_bounds("working").unwrap(), cx.debug_bounds("working-word").unwrap().left()), (line, word.left()));
        assert_eq!(cx.debug_bounds("working-face"), face);
    }

    #[gpui::test]
    fn a_step_that_finishes_nods_once_and_then_nothing_is_drawn(cx: &mut TestAppContext) {
        for worker in [bot(), Worker::Agent("claude-code".into())] {
            let (page, cx, drawn) = page(worker.clone(), cx);
            pass(1., &drawn, cx);
            assert_eq!(pass(60. * 2., &drawn, cx), 0, "{worker:?}: a long command costs no frame");
            change(&page, cx, |page| (page.words, page.nods) = (says("a", "Ran", "the tests", false), 1));
            let nodded = pass(1., &drawn, cx);
            assert!((18..=30).contains(&nodded), "{worker:?} moves for a third of a second: {nodded} frames");
            assert_eq!(pass(10., &drawn, cx), 0, "{worker:?} is at rest again");
            // Three more, told at once: one nod.
            change(&page, cx, |page| page.nods = 4);
            let nodded = pass(1., &drawn, cx);
            assert!((18..=30).contains(&nodded), "{worker:?}: {nodded} frames");
            // The next turn's count starts again: nothing finished.
            change(&page, cx, |page| page.nods = 0);
            assert_eq!(pass(1., &drawn, cx), 0, "{worker:?}");
        }
    }

    #[gpui::test]
    fn a_time_draws_once_each_time_it_changes(cx: &mut TestAppContext) {
        let (page, cx, drawn) = page(bot(), cx);
        let since = cx.background_executor.now();
        change(&page, cx, |page| page.words.timed = Some(Timed { words: "{}".into(), since, from: Duration::from_secs(10) }));
        pass(9.5, &drawn, cx);
        assert!(cx.debug_bounds("working-after").is_none());
        pass(1., &drawn, cx);
        assert!(cx.debug_bounds("working-after").is_some());
        assert_eq!(pass(40., &drawn, cx), 40, "once a second");
        pass(20., &drawn, cx);
        assert_eq!(pass(180., &drawn, cx), 180, "after a minute too");
    }

    #[gpui::test]
    fn reduce_motion_only_changes_the_words(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        for (worker, why) in [(bot(), None), (Worker::Agent("codex-cli".into()), None), (bot(), Some("Working for Neon"))] {
            let (page, cx, drawn) = page(worker, cx);
            change(&page, cx, |page| page.why = why.map(Into::into));
            assert_eq!(pass(3., &drawn, cx), 0);
            let before = drawn.get();
            change(&page, cx, |page| (page.look, page.words, page.nods) = (Look::Think, says("a", "Ran", "the tests", false), 1));
            pass(3., &drawn, cx);
            assert_eq!(drawn.get() - before, 1, "the new words, at once");
        }
    }
}
