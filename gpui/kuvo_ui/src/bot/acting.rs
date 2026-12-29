//! Faces that act what happens to their bots, over the view they're in.
//!
//! A bot's face stands still in a chat, a list or a head, until something happens: your message lands,
//! it's done, you write to it. The view its row is in is drawn once and kept; only the faces are drawn
//! again, on a [`FaceStage`] over it, and only while one of them moves and can be seen.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, Div, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement, Pixels, Render, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Task, Window, canvas, div, point, prelude::FluentBuilder as _, px,
};

use super::{Attention, Face, Look, Moment};
use crate::working_line::Worker;

/// How many pictures a second a moment has: it's short.
const PICTURES: f32 = 30.;
/// A moment waits this long for its face to be there. After that it's dropped, never played late.
const SOON: Duration = Duration::from_secs(1);

/// A face that's told what happens to its bot.
#[derive(Clone, Debug)]
pub(crate) struct Acting {
    pub(crate) face: Face,
    moment: Option<(Moment, Instant)>,
    attention: Option<Attention>,
    /// The pointer on it, which it looks at first.
    pointer: Option<Attention>,
}

impl Acting {
    pub(crate) fn new(face: Face) -> Self {
        Self { face, moment: None, attention: None, pointer: None }
    }

    /// Does this once, as soon as it's drawn: two are never played at once, the newer one is.
    pub(crate) fn play(&mut self, moment: Moment, now: Instant) {
        self.moment = Some((moment, now));
    }

    pub(crate) fn attend(&mut self, attention: Option<Attention>) {
        self.attention = attention;
    }

    pub(crate) fn point(&mut self, at: Option<Attention>) {
        self.pointer = at;
    }

    /// `dt` later, it's drawn. `busy`: it asks for you, which is never played over.
    pub(crate) fn step(&mut self, dt: f32, busy: bool, reduced: bool, now: Instant) {
        self.face.attend(self.pointer.or(self.attention));
        // (Before the moment begins: what it was at has gone on meanwhile.)
        self.face.step(dt);
        if let Some((moment, _)) = self.moment.take().filter(|(_, asked)| !busy && !reduced && now < *asked + SOON) {
            self.face.play(moment);
        }
    }
}

/// When what's drawn by itself needs its next picture.
#[derive(Default)]
pub(crate) struct Wake(Option<(Instant, Task<()>)>);

impl Wake {
    /// Nothing of it can be seen, or moves.
    pub(crate) fn rests(&mut self) {
        self.0 = None;
    }

    /// Draws the view again after `wait` (none: nothing moves). `of`: where the view keeps this.
    pub(crate) fn after<T: 'static>(&mut self, wait: Option<f32>, now: Instant, of: fn(&mut T) -> &mut Wake, cx: &mut Context<T>) {
        let Some(due) = wait.and_then(|wait| now.checked_add(Duration::from_secs_f32(wait))) else {
            return self.rests();
        };
        // (Drawn meanwhile for something else: the picture that was asked for still comes.)
        if self.0.as_ref().is_some_and(|(at, _)| *at <= due && *at > now) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(due.saturating_duration_since(now)).await;
            this.update(cx, |this, cx| {
                of(this).rests();
                cx.notify();
            })
            .ok();
        });
        self.0 = Some((due, task));
    }
}

/// Where a face is in the window, as its row was last laid out.
#[derive(Clone, Copy)]
struct Slot {
    bounds: Bounds<Pixels>,
    seen: gpui::ContentMask<Pixels>,
    /// How much of the view's end lies under what covers it.
    under: Pixels,
}

type Slots = Rc<RefCell<HashMap<SharedString, Slot>>>;

struct Faces {
    all: HashMap<SharedString, (Worker, Acting)>,
    slots: Slots,
    /// What a face is to do that isn't there yet: its row comes with it.
    soon: Vec<(SharedString, Moment, Instant)>,
    /// What each face has its eyes on, there or not yet.
    eyes: HashMap<SharedString, Attention>,
    last: Instant,
    wake: Wake,
    drawn: usize,
}

impl Faces {
    fn of(&mut self, key: &SharedString) -> Option<&mut Acting> {
        self.all.get_mut(key).map(|(_, acting)| acting)
    }

    fn paint(faces: &Entity<Self>, over: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let (now, reduced) = (cx.background_executor().now(), cx.reduce_motion());
        let seen: Vec<_> = faces.read(cx).slots.borrow().iter().filter_map(|(key, slot)| {
            let mut over = over;
            over.size.height = (over.size.height - slot.under).max(px(0.));
            let mut seen = slot.seen.clone();
            seen.bounds = seen.bounds.intersect(&over);
            seen.bounds.intersects(&slot.bounds).then(|| (key.clone(), slot.bounds, seen))
        }).collect();
        let painted = faces.update(cx, |faces, _| {
            let dt = now.saturating_duration_since(faces.last).as_secs_f32();
            faces.last = now;
            // (A face whose row is gone for good is forgotten; one only out of sight lives on.)
            faces.all.retain(|key, _| faces.slots.borrow().contains_key(key));
            faces.all.values_mut().for_each(|(_, acting)| acting.step(dt, false, reduced, now));
            faces.drawn += usize::from(!seen.is_empty());
            seen.iter().filter_map(|(key, bounds, seen)| {
                let (worker, acting) = faces.all.get(key)?;
                Some((key.clone(), worker.clone(), acting.face.clone(), *bounds, seen.clone()))
            }).collect::<Vec<_>>()
        });
        for (key, worker, face, bounds, seen) in &painted {
            let Some(wears) = worker.body() else { continue };
            window.with_content_mask(Some(seen.clone()), |window| face.paint(&format!("acting-{key}"), *bounds, wears, reduced, None, window, cx));
        }
        let wait = painted.iter().filter(|(_, worker, ..)| !reduced && worker.body().is_some()).filter_map(|(_, _, face, ..)| face.wait()).min_by(f32::total_cmp);
        faces.update(cx, |faces, cx| {
            let mut wake = std::mem::take(&mut faces.wake);
            wake.after(wait.map(|wait| wait.max(1. / PICTURES)), now, |faces: &mut Faces| &mut faces.wake, cx);
            faces.wake = wake;
        });
    }
}

impl Render for Faces {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let faces = cx.entity();
        canvas(|_, _, _| (), move |bounds, _, window, cx| Faces::paint(&faces, bounds, window, cx)).size_full()
    }
}

/// Where the faces of a view are drawn: over it, beside it in the tree.
#[derive(Clone)]
pub struct FaceStage {
    faces: Entity<Faces>,
    slots: Slots,
    /// Whether the view is under one: without it, a face draws itself, still.
    stands: Rc<Cell<bool>>,
}

impl FaceStage {
    pub fn new(cx: &mut App) -> Self {
        let slots = Slots::default();
        let now = cx.background_executor().now();
        let faces = Faces { all: HashMap::new(), slots: slots.clone(), soon: Vec::new(), eyes: HashMap::new(), last: now, wake: Wake::default(), drawn: 0 };
        Self { faces: cx.new(|_| faces), slots, stands: Rc::default() }
    }

    /// The view is laid out again: its faces are where its rows say, or nowhere.
    pub fn clear(&self) {
        self.slots.borrow_mut().clear();
    }

    /// The layer the faces are drawn on: goes over the view, as large as it is.
    pub fn layer(&self) -> Div {
        self.stands.set(true);
        div().absolute().inset_0().child(self.faces.clone())
    }

    /// `key`'s face does this once.
    pub fn play(&self, key: &str, moment: Moment, cx: &mut App) {
        let now = cx.background_executor().now();
        if self.faces.read(cx).all.contains_key(key) {
            return self.tell(key, cx, |acting| acting.play(moment, now));
        }
        self.faces.update(cx, |faces, _| {
            faces.soon.retain(|(_, _, asked)| now < *asked + SOON);
            faces.soon.push((key.to_owned().into(), moment, now));
        });
    }

    /// `key`'s face has its eyes on this until it's told otherwise.
    pub fn attend(&self, key: &str, attention: Option<Attention>, cx: &mut App) {
        self.faces.update(cx, |faces, _| match attention {
            Some(attention) => drop(faces.eyes.insert(key.to_owned().into(), attention)),
            None => drop(faces.eyes.remove(key)),
        });
        if self.faces.read(cx).all.get(key).is_some_and(|(_, acting)| acting.attention != attention) {
            self.tell(key, cx, |acting| acting.attend(attention));
        }
    }

    fn tell(&self, key: &str, cx: &mut App, how: impl FnOnce(&mut Acting)) {
        self.faces.update(cx, |faces, cx| {
            if let Some(acting) = faces.of(&key.to_owned().into()) {
                how(acting);
                cx.notify();
            }
        });
    }

    /// What `key`'s face does now: for tests.
    #[doc(hidden)]
    pub fn doing(&self, key: &str, cx: &App) -> (Option<Moment>, Option<Attention>) {
        self.faces.read(cx).all.get(key).map_or((None, None), |(_, acting)| acting.face.doing())
    }

    /// How many pictures of the faces were drawn: for tests.
    #[doc(hidden)]
    pub fn drawn(&self, cx: &App) -> usize {
        self.faces.read(cx).drawn
    }
}

/// How far from the middle of `bounds` the pointer is, for a face to look there.
pub(crate) fn towards(at: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> Attention {
    let part = |at: Pixels, middle: Pixels, whole: Pixels| (f32::from(at - middle) / f32::from(whole).max(1.) * 2.).clamp(-1., 1.);
    let middle = bounds.center();
    Attention::Pointer { across: part(at.x, middle.x, bounds.size.width), down: part(at.y, middle.y, bounds.size.height) }
}

/// Pointed at, what's in `face` looks towards the pointer; pressed, it winks.
pub(crate) fn plays_along(
    face: gpui::Stateful<Div>, at: Rc<Cell<Bounds<Pixels>>>, point: impl Fn(Option<Attention>, &mut App) + Clone + 'static, press: impl Fn(&mut App) + 'static,
) -> gpui::Stateful<Div> {
    let leaves = point.clone();
    face.on_mouse_move(move |event, _, cx| point(Some(towards(event.position, at.get())), cx))
        .on_hover(move |on, _, cx| if !on { leaves(None, cx) })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| press(cx))
}

/// A bot's face on a stage, where it stands in its row: looking at you, until something happens.
#[derive(IntoElement)]
pub struct StagedFace {
    key: SharedString,
    worker: Worker,
    size: Pixels,
    stage: Option<FaceStage>,
    under: Pixels,
    plays: bool,
}

impl StagedFace {
    pub fn new(key: impl Into<SharedString>, worker: Worker, size: Pixels, stage: Option<FaceStage>) -> Self {
        Self { key: key.into(), worker, size, stage, under: px(0.), plays: false }
    }

    /// This much of the view's end is under what covers it: the face isn't drawn on that.
    pub fn under(mut self, under: Pixels) -> Self {
        self.under = under;
        self
    }

    /// It looks towards the pointer on it, and winks when it's pressed.
    pub fn plays_along(mut self) -> Self {
        self.plays = true;
        self
    }
}

impl RenderOnce for StagedFace {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { key, worker, size, stage, under, plays } = self;
        let stage = stage.filter(|stage| stage.stands.get());
        if let Some(stage) = &stage {
            stage.faces.update(cx, |faces, _| {
                let is = faces.all.get(&key).is_some_and(|(was, _)| *was == worker);
                if !is {
                    let mut acting = Acting::new(Face::new(Look::Rest));
                    acting.attend(faces.eyes.get(&key).copied());
                    faces.soon.retain(|(of, moment, asked)| {
                        if *of == key {
                            acting.play(*moment, *asked);
                        }
                        *of != key
                    });
                    faces.all.insert(key.clone(), (worker.clone(), acting));
                }
            });
        }
        let at = Rc::new(Cell::new(Bounds::new(point(px(0.), px(0.)), gpui::size(size, size))));
        let (slots, placed) = (stage.as_ref().map(|stage| stage.slots.clone()), at.clone());
        let of = key.clone();
        let face = canvas(
            move |bounds, window, _| {
                placed.set(bounds);
                if let Some(slots) = &slots {
                    slots.borrow_mut().insert(of, Slot { bounds, seen: window.content_mask(), under });
                }
                slots.is_some()
            },
            move |bounds, staged, window, cx| {
                if let Some(wears) = worker.body().filter(|_| !staged) {
                    Face::new(Look::Rest).paint("face", bounds, wears, true, None, window, cx);
                }
            },
        ).size_full();
        div().id(SharedString::from(format!("acts-{key}"))).flex_none().size(size).child(face).when_some(stage.filter(|_| plays), |d, stage| {
            let (points, on, pressed) = (stage.clone(), key.clone(), key);
            plays_along(d, at, move |at, cx| points.tell(&on, cx, |acting| acting.point(at)), move |cx| stage.play(&pressed, Moment::Pressed, cx))
        })
    }
}
