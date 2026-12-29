//! The line under a conversation while its agent works: whose work it is, what it's doing in a few
//! words, and in a session how many steps the turn has taken so far.
//!
//! It's one row of one height from a turn's start to its end: only what's in it changes, so nothing
//! above it moves. While the agent works a soft light passes over the words; while it waits for you
//! or nobody hears from it, nothing moves and no picture is asked for. What moves is drawn on a
//! [`LineStage`] over the chat, so the chat isn't laid out for it. What the line says and when that
//! may change are the box's (`activity.line`); this draws it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, ClickEvent, ContentMask, Context, Div, ElementId, Entity, Font, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Render, RenderOnce, Role, ShapedLine, SharedString, StatefulInteractiveElement as _, Styled, TextAlign, TextRun, Window, canvas, div, point,
    prelude::FluentBuilder as _, px, size, svg,
};

use crate::{
    Disclosure,
    bot::{Attention, Face, FaceStage, Look, Material, Moment, Shape, Wears, acting::{Acting, Wake, plays_along}},
    button::line_focus,
    icon::{mark_color, provider_mark},
    theme::{ActiveTheme, MEDIUM, StyledType, TypeSize, UI_FONT, radius, scaled, space},
};

/// Whose work it is: what the line leads with.
#[derive(Clone, Debug, PartialEq)]
pub enum Worker {
    /// A bot, by its look: its own face.
    Bot { shape: Shape, color: SharedString, material: Material },
    /// A coding agent or model with no bot, by its provider: its logo, which keeps still.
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

/// What the line says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineWords {
    /// Who it's about, where several may be: their names, which stand out ("Ren and Wren").
    pub who: Option<SharedString>,
    /// "Running the tests"; after a name "is running the tests".
    pub words: SharedString,
}

impl LineWords {
    pub fn new(words: impl Into<SharedString>) -> Self {
        Self { who: None, words: words.into() }
    }

    pub fn of(who: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { who: Some(who.into()), words: words.into() }
    }

    fn whole(&self) -> SharedString {
        match &self.who {
            Some(who) if !self.words.is_empty() => format!("{who} {}", self.words).into(),
            Some(who) => who.clone(),
            None => self.words.clone(),
        }
    }
}

/// How long it has been: "20 s", "3 min 5 s", "1 h 5 min".
fn long(been: Duration) -> String {
    let seconds = been.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds} s"),
        (0, minutes, seconds) => format!("{minutes} min {seconds} s"),
        (hours, minutes, _) => format!("{hours} h {minutes} min"),
    }
}

/// A bot's face, its gap to the words, and a logo's square and gap.
pub(crate) const FACE: f32 = 20.;
pub(crate) const FACE_GAP: f32 = 10.;
const LOGO: f32 = 18.;
/// How far one face is from the next where several work, and how many are drawn.
const NEXT_FACE: f32 = 15.;
/// How many seconds one is ahead of the next in what they do.
const APART: f32 = 0.9;
const FACES: usize = 3;
/// New words come in this long (s).
const IN: f32 = 0.18;
/// The light and the face share one clock of this many pictures a second.
const PICTURES: f32 = 15.;

/// The line's height, whatever it says.
pub fn working_line_height() -> Pixels {
    scaled(px(22.))
}

/// The soft light that passes over the words while their agent is at work.
mod light {
    /// It passes once in this long, and takes this long over them (s).
    pub const EVERY: f32 = 4.;
    const TAKES: f32 = 1.3;
    /// How wide it is, and where in that it begins, is brightest and ends (points).
    const WIDE: f32 = 150.;
    const FROM: f32 = 0.35 * WIDE;
    const MOST: f32 = 0.5 * WIDE;
    const TO: f32 = 0.65 * WIDE;

    /// Where its left edge is over words this `wide`, `t` seconds after it began.
    fn left(t: f32, wide: f32) -> f32 {
        -WIDE + (wide + WIDE) * (t % EVERY / TAKES)
    }

    /// How bright it is `x` points into the words (0 to 1).
    pub fn at(t: f32, x: f32, wide: f32) -> f32 {
        if t % EVERY >= TAKES {
            return 0.;
        }
        let into = x - left(t, wide);
        (1. - (into - MOST).abs() / (TO - MOST)).max(0.)
    }

    /// How long until it's on the words: 0 while it is.
    pub fn away(t: f32, wide: f32) -> f32 {
        let t = t % EVERY;
        let when = |left: f32| (left + WIDE) / (wide + WIDE) * TAKES;
        let (comes, goes) = (when(-TO), when(wide - FROM));
        if t < comes { comes - t } else if t < goes { 0. } else { EVERY - t + comes }
    }
}

/// Where the line's parts are in the window, as its row was last laid out.
#[derive(Clone, Copy)]
struct Slot {
    faces: Bounds<Pixels>,
    words: Bounds<Pixels>,
    /// What of them can be seen, and how much of the chat's end lies under what covers it.
    seen: ContentMask<Pixels>,
    under: Pixels,
}

/// What moves in the line: its faces and its words, with the light over them. It's drawn by itself,
/// so that nothing around it's laid out again for it.
struct Living {
    faces: Vec<(Worker, Acting)>,
    /// What the line's first face does as it comes.
    comes: Option<(Moment, Instant)>,
    look: Look,
    words: LineWords,
    /// Since the words changed, and since the light began (s).
    changed: f32,
    lit: f32,
    last: Instant,
    wake: Wake,
    slot: Rc<Cell<Option<Slot>>>,
    /// Pictures of it so far: for tests.
    drawn: usize,
}

impl Living {
    fn new(slot: Rc<Cell<Option<Slot>>>, now: Instant) -> Living {
        Living { faces: Vec::new(), comes: None, look: Look::default(), words: LineWords::default(), changed: IN, lit: 0., last: now, wake: Wake::default(), slot, drawn: 0 }
    }

    fn say(&mut self, workers: &[Worker], look: Look, words: LineWords) {
        let same = self.faces.len() == workers.len().min(FACES) && self.faces.iter().zip(workers).all(|((was, _), now)| was == now);
        if !same {
            self.faces = workers.iter().take(FACES).enumerate().map(|(n, worker)| (worker.clone(), Acting::new(Face::new(look).ahead(n as f32 * APART)))).collect();
            if let Some((moment, at)) = self.comes.take() {
                self.play(moment, at);
            }
        }
        // (Also where it only leaves one state for another.)
        if self.look.lit() != look.lit() {
            self.lit = 0.;
        }
        self.look = look;
        self.faces.iter_mut().for_each(|(_, acting)| acting.face.look(look));
        if self.words != words {
            self.changed = if self.words.words.is_empty() { IN } else { 0. };
            self.words = words;
        }
    }

    fn play(&mut self, moment: Moment, now: Instant) {
        if self.faces.is_empty() {
            self.comes = Some((moment, now));
        }
        self.faces.iter_mut().for_each(|(_, acting)| acting.play(moment, now));
    }

    fn step(&mut self, now: Instant, reduced: bool) {
        let dt = now.saturating_duration_since(self.last).as_secs_f32();
        self.last = now;
        let busy = self.look.asks();
        self.faces.iter_mut().for_each(|(_, acting)| acting.step(dt, busy, reduced, now));
        self.lit += dt;
        self.changed = if reduced { IN } else { (self.changed + dt).min(IN) };
    }

    /// How long until it needs another picture, its words this `wide` (none while nothing moves).
    fn wait(&self, wide: f32, reduced: bool) -> Option<f32> {
        if reduced {
            return None;
        }
        let words = (self.changed < IN).then_some(0.);
        let light = self.look.lit().then(|| light::away(self.lit, wide));
        let faces = self.faces.iter().filter(|(worker, _)| worker.body().is_some()).filter_map(|(_, acting)| acting.face.wait());
        faces.chain(words).chain(light).min_by(f32::total_cmp).map(|wait| wait.max(1. / PICTURES))
    }

    /// Paints it where its row left room for it, over a chat that's at `over`, and asks for its next
    /// picture.
    fn paint(line: &Entity<Living>, over: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut App) {
        let slot = line.read(cx).slot.get().map(|mut slot| {
            if let Some(mut over) = over {
                over.size.height = (over.size.height - slot.under).max(px(0.));
                slot.seen.bounds = slot.seen.bounds.intersect(&over);
            }
            slot
        });
        let Some(slot) = slot.filter(|slot| slot.seen.bounds.intersects(&slot.faces.union(&slot.words))) else {
            line.update(cx, |line, _| line.wake.rests());
            return;
        };
        let (now, reduced) = (cx.background_executor().now(), cx.reduce_motion());
        let (faces, words, look, lit, shown) = line.update(cx, |line, _| {
            line.step(now, reduced);
            line.drawn += 1;
            (line.faces.clone(), line.words.clone(), line.look, line.lit, line.changed / IN)
        });
        let around = cx.theme().colors.background;
        let wide = window.with_content_mask(Some(slot.seen), |window| {
            for (n, (worker, Acting { face, .. })) in faces.iter().enumerate().rev() {
                let Some(wears) = worker.body() else { continue };
                let left = slot.faces.left() + scaled(px(NEXT_FACE)) * n as f32;
                let around = (n + 1 < faces.len()).then_some(around);
                face.paint(&format!("face-{n}"), Bounds::new(point(left, slot.faces.top()), size(slot.faces.size.height, slot.faces.size.height)), wears, reduced, around, window, cx);
            }
            paint_words(&words, look, (!reduced).then_some(lit), shown, slot.words, window, cx)
        });
        line.update(cx, |line, cx| {
            let (wait, mut wake) = (line.wait(wide, reduced), std::mem::take(&mut line.wake));
            wake.after(wait, now, |line: &mut Living| &mut line.wake, cx);
            line.wake = wake;
        });
    }
}

impl Render for Living {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = cx.entity();
        canvas(|_, _, _| (), move |bounds, _, window, cx| Living::paint(&line, Some(bounds), window, cx)).size_full()
    }
}

fn ink(weight: FontWeight) -> Font {
    Font { weight, ..gpui::font(UI_FONT) }
}

/// The words' text, and how each part of it is set: a name and what's asked of you stand out.
fn set(words: &LineWords, look: Look) -> (SharedString, usize, FontWeight) {
    let text = words.whole();
    let who = words.who.as_ref().map_or(0, |who| who.len());
    (text, who, if look.asks() { MEDIUM } else { FontWeight::NORMAL })
}

fn shape(text: SharedString, runs: &[TextRun], window: &Window) -> ShapedLine {
    window.text_system().shape_line(text, TypeSize::Small.size(), runs, None)
}

fn run(len: usize, weight: FontWeight, color: Hsla) -> TextRun {
    TextRun { len, font: ink(weight), color, background_color: None, underline: None, strikethrough: None }
}

fn plainly(text: &SharedString, who: usize, weight: FontWeight, window: &Window) -> ShapedLine {
    let runs = [run(who, MEDIUM, Hsla::default()), run(text.len() - who, weight, Hsla::default())];
    shape(text.clone(), &runs.into_iter().filter(|run| run.len > 0).collect::<Vec<_>>(), window)
}

/// Paints the words in `room`, `lit` for so long (none: without the light), and says how wide what the
/// light passes over is. What doesn't fit ends in "…".
fn paint_words(words: &LineWords, look: Look, lit: Option<f32>, shown: f32, room: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> f32 {
    let (mut text, mut who, weight) = set(words, look);
    if text.is_empty() {
        return 0.;
    }
    let mut line = plainly(&text, who, weight, window);
    if line.width() > room.size.width + px(1.) {
        let dots = plainly(&"…".into(), 0, weight, window).width();
        let fits = line.index_for_x((room.size.width - dots).max(px(0.))).unwrap_or(0);
        text = format!("{}…", text[..fits].trim_end()).into();
        who = who.min(text.len() - "…".len());
        line = plainly(&text, who, weight, window);
    }
    let c = &cx.theme().colors;
    let from = f32::from(line.x_for_index(who));
    let wide = f32::from(line.width()) - from;
    let grey = c.text_faint.blend(c.text_muted.opacity(0.4));
    let color = |x: f32| {
        let color = if look.asks() {
            c.text
        } else {
            match lit.filter(|_| look.lit()) {
                // (In steps, so that most neighbours are one run.)
                Some(lit) => grey.blend(c.text.opacity((light::at(lit, x - from, wide) * 16.).round() / 16.)),
                None => grey,
            }
        };
        color.opacity(shown)
    };
    let mut runs: Vec<TextRun> = Vec::new();
    if who > 0 {
        runs.push(run(who, MEDIUM, c.text));
    }
    for (at, letter) in text[who..].char_indices() {
        let at = who + at;
        let middle = (f32::from(line.x_for_index(at)) + f32::from(line.x_for_index(at + letter.len_utf8()))) / 2.;
        let color = color(middle);
        match runs.last_mut().filter(|last| at > who && last.color == color) {
            Some(last) => last.len += letter.len_utf8(),
            None => runs.push(run(letter.len_utf8(), weight, color)),
        }
    }
    shape(text, &runs, window).paint(room.origin, room.size.height, TextAlign::Left, None, window, cx).ok();
    wide
}

/// Where a chat's line is drawn: over the chat, beside it in the tree. A chat is long, so it's kept as
/// it was drawn ([`gpui::AnyView::cached`]) and only its line moves.
#[derive(Clone)]
pub struct LineStage {
    line: Entity<Living>,
    slot: Rc<Cell<Option<Slot>>>,
    /// Whether the chat is under one: without it, the line's row draws the line itself.
    stands: Rc<Cell<bool>>,
    chats: Rc<Cell<usize>>,
    /// The chat's other faces that may move: its last message's.
    faces: FaceStage,
}

impl LineStage {
    pub fn new(cx: &mut App) -> Self {
        let slot = Rc::default();
        let now = cx.background_executor().now();
        Self { line: cx.new(|_| Living::new(Rc::clone(&slot), now)), slot, stands: Rc::default(), chats: Rc::default(), faces: FaceStage::new(cx) }
    }

    /// The chat is laid out again: its line is where its row says, or nowhere.
    pub fn clear(&self) {
        self.slot.set(None);
        self.faces.clear();
        self.chats.set(self.chats.get() + 1);
    }

    /// `chat` with the line over it.
    pub fn over(&self, chat: impl IntoElement) -> Div {
        self.stands.set(true);
        div().relative().size_full().child(chat).child(self.faces.layer()).child(div().absolute().inset_0().child(self.line.clone()))
    }

    /// Where the faces are that no line has.
    pub fn faces(&self) -> &FaceStage {
        &self.faces
    }

    /// The line's face does this once, unless it asks for you.
    pub fn play(&self, moment: Moment, cx: &mut App) {
        let now = cx.background_executor().now();
        self.line.update(cx, |line, cx| {
            line.play(moment, now);
            cx.notify();
        });
    }

    /// What the line's face does now: for tests.
    #[doc(hidden)]
    pub fn doing(&self, cx: &App) -> (Option<Moment>, Option<Attention>) {
        self.line.read(cx).faces.first().map_or((None, None), |(_, acting)| acting.face.doing())
    }

    /// How many pictures of the line were drawn: for tests.
    #[doc(hidden)]
    pub fn drawn(&self, cx: &App) -> usize {
        self.line.read(cx).drawn
    }

    /// How many times the chat was laid out: for tests.
    #[doc(hidden)]
    pub fn chats(&self) -> usize {
        self.chats.get()
    }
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
    workers: Vec<Worker>,
    look: Look,
    words: LineWords,
    why: Option<SharedString>,
    since: Option<Instant>,
    steps: Option<StepCount>,
    lead: Option<Pixels>,
    stage: Option<LineStage>,
    /// What's over the chat's end (its composer): the line isn't drawn on it.
    under: Pixels,
}

impl WorkingLine {
    pub fn new(id: impl Into<ElementId>, worker: Worker, look: Look, words: LineWords) -> Self {
        Self::several(id, vec![worker], look, words)
    }

    /// Several at work at once: their faces, each a little over the next.
    pub fn several(id: impl Into<ElementId>, workers: Vec<Worker>, look: Look, words: LineWords) -> Self {
        Self { id: id.into(), workers, look, words, why: None, since: None, steps: None, lead: None, stage: None, under: px(0.) }
    }

    /// Its face or logo stands in this much room, and its words a [`space::S2`] after it: as the rows
    /// it's among have theirs, where several speak.
    pub fn lead(mut self, room: Pixels) -> Self {
        self.lead = Some(room);
        self
    }

    /// Why it works ("Working for Neon"), said while it's pointed at.
    pub fn why(mut self, why: Option<SharedString>) -> Self {
        self.why = why;
        self
    }

    /// When it began, for how long that has been: said while it's pointed at.
    pub fn since(mut self, since: Option<Instant>) -> Self {
        self.since = since;
        self
    }

    /// The turn's steps so far, at the line's end: a session's.
    pub fn steps(mut self, steps: Option<StepCount>) -> Self {
        self.steps = steps;
        self
    }

    /// Drawn on `stage`, but not under what covers this much of the chat's end.
    pub fn on(mut self, stage: Option<LineStage>, under: Pixels) -> Self {
        (self.stage, self.under) = (stage, under);
        self
    }
}

/// What the line says while it's pointed at.
fn pointed(why: Option<&SharedString>, been: Option<Duration>) -> Option<SharedString> {
    match (why, been.map(long)) {
        (Some(why), Some(been)) => Some(format!("{why} · {been}").into()),
        (Some(why), None) => Some(why.clone()),
        (None, Some(been)) => Some(format!("{been} so far").into()),
        (None, None) => None,
    }
}

impl RenderOnce for WorkingLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let look = self.look;
        let stage = self.stage.filter(|stage| stage.stands.get());
        let (line, slot) = match &stage {
            Some(stage) => (stage.line.clone(), stage.slot.clone()),
            None => {
                let line = window.use_keyed_state(self.id.clone(), cx, |_, _| Living::new(Rc::default(), now));
                let slot = line.read(cx).slot.clone();
                (line, slot)
            }
        };
        let reduced = cx.reduce_motion();
        line.update(cx, |line, _| {
            // (Its last picture may be long ago: what's new begins now, not then.)
            line.step(now, reduced);
            line.say(&self.workers, look, self.words.clone());
        });

        let c = &cx.theme().colors;
        let bodies = self.workers.iter().filter(|worker| worker.body().is_some()).count().min(FACES);
        let (face, mark) = (scaled(px(FACE)), scaled(px(LOGO)));
        let wide = face + scaled(px(NEXT_FACE)) * bodies.saturating_sub(1) as f32;
        let (room, gap) = match self.lead {
            Some(room) => (room.max(wide), space::S2),
            None if bodies > 0 => (wide, scaled(px(FACE_GAP))),
            None => (mark, space::S2),
        };
        let logo = match self.workers.first() {
            Some(Worker::Agent(provider)) => provider_mark(provider).map(|(service, path)| {
                let color = if look == Look::Shut { c.text_faint } else { mark_color(service).unwrap_or(c.text) };
                svg().path(path).debug_selector(|| format!("working-mark-{service}")).size(mark - px(1.)).flex_none().text_color(color)
            }),
            _ => None,
        };
        let faces = Rc::new(Cell::new(Bounds::default()));
        let (points, presses) = (line.clone(), line.clone());
        let point = move |at, cx: &mut App| points.update(cx, |line, cx| {
            line.faces.iter_mut().for_each(|(_, acting)| acting.point(at));
            cx.notify();
        });
        let press = move |cx: &mut App| {
            let now = cx.background_executor().now();
            presses.update(cx, |line, cx| {
                line.play(Moment::Pressed, now);
                cx.notify();
            });
        };
        let leads = div()
            .id("working-leads")
            .debug_selector(|| if bodies > 0 { "working-face".into() } else { "working-agent".into() })
            .relative().flex_none().w(room).h(face).flex().items_center().justify_center().children(logo)
            .child(canvas({ let faces = faces.clone(); move |bounds, _, _| faces.set(bounds) }, |_, _, _, _| {}).w(wide).h(face).when(bodies == 0, |d| d.absolute()));
        let leads = if bodies > 0 { plays_along(leads, faces.clone(), point, press) } else { leads };

        let said = self.words.whole();
        let (text, who, weight) = set(&self.words, look);
        let width = if text.is_empty() { px(0.) } else { plainly(&text, who, weight, window).width().ceil() };
        let (staged, under) = (stage.is_some(), self.under);
        let words = div().debug_selector(|| "working-word".into()).h_full().w(width).min_w_0().child(
            canvas(
                move |bounds, window, _| {
                    slot.set(Some(Slot { faces: faces.get(), words: bounds, seen: window.content_mask(), under }));
                },
                move |_, _, window, cx| {
                    if !staged {
                        Living::paint(&line, None, window, cx);
                    }
                },
            )
            .size_full(),
        );
        let (why, since) = (self.why, self.since);
        let points = why.is_some() || since.is_some();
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
            .child(
                div().id("working-says").min_w_0().h_full().flex().items_center().gap(gap).child(leads).child(words)
                    .when(points, |d| d.tooltip(move |_, cx| {
                        let been = since.map(|since| cx.background_executor().now().saturating_duration_since(since));
                        crate::menu::Tooltip::label(pointed(why.as_ref(), been).unwrap_or_default()).build(cx)
                    })),
            )
            .child(div().flex_1())
            .children(self.steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Appearance, Theme};
    use gpui::{TestAppContext, VisualTestContext};

    /// The line in a chat, and how often that was drawn. `stage`: over it, as in the app.
    struct Chat {
        worker: Worker,
        look: Look,
        words: LineWords,
        steps: Option<usize>,
        why: Option<SharedString>,
        stage: LineStage,
        /// How far down the line is, in a chat 200 points high, and how much covers its end.
        at: f32,
        under: f32,
        drawn: Rc<Cell<usize>>,
    }

    impl Render for Chat {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn.set(self.drawn.get() + 1);
            self.stage.clear();
            div().size_full().overflow_hidden().pt(px(self.at)).child(
                div().w(px(500.)).child(
                    WorkingLine::new("working", self.worker.clone(), self.look, self.words.clone())
                        .why(self.why.clone())
                        .on(Some(self.stage.clone()), px(self.under))
                        .steps(self.steps.map(|steps| StepCount::new("steps", Some(steps), false))),
                ),
            )
        }
    }

    struct Page(Entity<Chat>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let kept = gpui::AnyView::from(self.0.clone()).cached(gpui::StyleRefinement::default().size_full());
            div().w(px(600.)).h(px(200.)).child(self.0.read(cx).stage.over(kept))
        }
    }

    struct Open<'a> {
        chat: Entity<Chat>,
        cx: &'a mut VisualTestContext,
    }

    fn open(worker: Worker, cx: &mut TestAppContext) -> Open<'_> {
        cx.update(|cx| cx.set_global(Theme::new(Appearance::Light)));
        let stage = cx.update(LineStage::new);
        let chat = cx.new(|_| Chat {
            worker, look: Look::Work, words: LineWords::new("Running the tests"), steps: None, why: None, stage, at: 0., under: 0., drawn: Rc::default(),
        });
        let (_, cx) = cx.add_window_view(|_, _| Page(chat.clone()));
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        Open { chat, cx }
    }

    impl Open<'_> {
        fn change(&mut self, how: impl FnOnce(&mut Chat)) {
            self.chat.update(self.cx, |chat, cx| {
                how(chat);
                cx.notify();
            });
            self.cx.run_until_parked();
        }

        fn drawn(&mut self) -> (usize, usize) {
            self.chat.read_with(self.cx, |chat, cx| (chat.drawn.get(), chat.stage.drawn(cx)))
        }

        /// How many times the chat, and then its line, were drawn in the next `seconds`.
        fn pass(&mut self, seconds: f32) -> (usize, usize) {
            let before = self.drawn();
            for _ in 0..(seconds * 60.) as usize {
                self.cx.executor().advance_clock(Duration::from_micros(16_667));
                self.cx.run_until_parked();
                self.cx.update(|window, cx| window.simulate_next_frame(cx));
                self.cx.run_until_parked();
            }
            let after = self.drawn();
            (after.0 - before.0, after.1 - before.1)
        }

        fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
            self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't there"))
        }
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

    #[test]
    fn the_light_passes_over_the_words_and_then_waits() {
        for wide in [40., 120., 400.] {
            let bright = |t: f32| (0..=wide as usize).map(|x| light::at(t, x as f32, wide)).fold(0., f32::max);
            for tick in 0..(light::EVERY * 100.) as usize {
                let t = tick as f32 / 100.;
                let away = light::away(t, wide);
                assert!((0. ..light::EVERY).contains(&away));
                assert!(away == 0. || bright(t) < 0.05, "{wide}: on the words at {t}, and said to be {away} away");
                let then = if away == 0. { t.max(0.05) - 0.05 } else { t + away };
                assert!(bright(then % light::EVERY) + bright((then + 0.05) % light::EVERY) > 0., "{wide}: comes {away} after {t}");
            }
            assert!(bright(0.65) > 0.95 && bright(1.5) == 0.);
        }
    }

    #[test]
    fn pointed_at_it_says_why_and_for_how_long() {
        let been = |s| Some(Duration::from_secs(s));
        let why = "Working for Neon".into();
        assert_eq!(pointed(Some(&why), been(125)).unwrap(), "Working for Neon · 2 min 5 s");
        assert_eq!(pointed(Some(&why), None).unwrap(), "Working for Neon");
        assert_eq!(pointed(None, been(9)).unwrap(), "9 s so far");
        assert_eq!(pointed(None, been(3912)).unwrap(), "1 h 5 min so far");
        assert_eq!(pointed(None, None), None);
    }

    /// Also where nothing was drawn for a while, as between two passes of the light.
    #[gpui::test]
    fn new_words_come_in_from_nothing(cx: &mut TestAppContext) {
        let mut line = open(Worker::Agent("claude-code".into()), cx);
        line.change(|chat| (chat.look, chat.words) = (Look::You, LineWords::new("Needs your answer")));
        line.pass(5.);
        line.change(|chat| (chat.look, chat.words) = (Look::Think, LineWords::new("Thinking")));
        let shown = |line: &mut Open| line.chat.read_with(line.cx, |chat, cx| chat.stage.line.read(cx).changed);
        assert!(shown(&mut line) < 0.02);
        line.pass(0.3);
        assert_eq!(shown(&mut line), IN);
    }

    #[gpui::test]
    fn an_unread_or_unknown_provider_keeps_the_marks_place(cx: &mut TestAppContext) {
        let mut line = open(Worker::Agent("".into()), cx);
        let words = line.bounds("working-word");
        for provider in ["new-provider", "codex-cli@work", "", "claude-code"] {
            line.change(|chat| chat.worker = Worker::Agent(provider.into()));
            assert_eq!(line.bounds("working-word"), words);
            assert!(line.cx.debug_bounds("working-face").is_none());
            assert_eq!(line.cx.debug_bounds("working-mark-codex").is_some(), provider == "codex-cli@work");
            assert_eq!(line.cx.debug_bounds("working-mark-claude").is_some(), provider == "claude-code");
        }
        line.change(|chat| chat.worker = bot());
        line.bounds("working-face");
        assert!(line.cx.debug_bounds("working-mark-claude").is_none());
    }

    #[gpui::test]
    fn its_height_and_its_words_place_are_the_same_whatever_it_says(cx: &mut TestAppContext) {
        let mut line = open(bot(), cx);
        let (row, word) = (line.bounds("working"), line.bounds("working-word"));
        assert_eq!(row.size.height, working_line_height());
        let long = "Update the relay so a computer that was away for a week gets every message it missed, in order, once";
        for (look, words, steps) in [
            (Look::Read, "Reading files", Some(1)),
            (Look::You, "Needs your answer", Some(1)),
            (Look::Work, long, Some(12)),
            (Look::Start, "", Some(12)),
            (Look::Shut, "No word for 2 min", Some(12)),
        ] {
            line.change(|chat| (chat.look, chat.words, chat.steps) = (look, LineWords::new(words), steps));
            for _ in 0..2 {
                assert_eq!(line.bounds("working"), row, "{words:?}");
                let (said, steps) = (line.bounds("working-word"), line.bounds("steps"));
                assert_eq!(said.left(), word.left());
                assert!(said.right() < steps.left() && (steps.right() - row.right()).abs() < px(1.), "the count sits at the line's end");
                line.pass(1.);
            }
        }
    }

    /// The light and the face move by themselves: the chat is never drawn for them.
    #[gpui::test]
    fn the_chat_is_never_drawn_for_what_moves_in_its_line(cx: &mut TestAppContext) {
        for worker in [bot(), Worker::Agent("claude-code".into())] {
            let mut line = open(worker, cx);
            line.pass(1.);
            let (chat, own) = line.pass(20.);
            assert_eq!(chat, 0);
            assert!((40..=310).contains(&own), "no more than 15 pictures a second: {own}");
        }
    }

    #[gpui::test]
    fn nothing_is_drawn_while_it_waits_for_you_or_nobody_hears_it_or_it_is_out_of_sight(cx: &mut TestAppContext) {
        let mut line = open(bot(), cx);
        for (look, words) in [(Look::You, "Needs your answer"), (Look::Ok, "Needs your OK"), (Look::Shut, "No word for 2 min")] {
            line.change(|chat| (chat.look, chat.words) = (look, LineWords::new(words)));
            line.pass(2.);
            // (One that asks you blinks: eight times in a minute.)
            let (chat, drawn) = line.pass(60.);
            assert!(chat == 0 && drawn <= if look.asks() { 48 } else { 0 }, "{words}: {chat}, {drawn}");
        }
        line.change(|chat| (chat.look, chat.words) = (Look::Work, LineWords::new("Running the tests")));
        assert!(line.pass(2.).1 > 0);
        // Scrolled away, or under the message box.
        for (at, under) in [(400., 0.), (150., 60.)] {
            line.change(|chat| (chat.at, chat.under) = (at, under));
            line.pass(0.2);
            assert_eq!(line.pass(10.), (0, 0), "{at} {under}");
            line.change(|chat| (chat.at, chat.under) = (0., 0.));
            assert!(line.pass(2.).1 > 0, "back in sight");
        }
    }

    #[gpui::test]
    fn with_reduced_motion_only_the_words_change(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let mut line = open(bot(), cx);
        assert_eq!(line.pass(3.), (0, 0));
        let before = line.drawn();
        line.change(|chat| (chat.look, chat.words) = (Look::Think, LineWords::new("Thinking")));
        line.pass(3.);
        let after = line.drawn();
        assert_eq!((after.0 - before.0, after.1 - before.1), (1, 1), "the new words, at once");
    }
}
