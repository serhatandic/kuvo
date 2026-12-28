//! A bot painted in a window, in flat colour or in a material.
//!
//! Flat colour is paths. A material is a picture, drawn for the screen's own pixels and kept by the
//! element that shows it: it's drawn again only when what it shows changes, copies that show the
//! same share one, and it goes with the last element that shows it (scrolled away, another page).
//! While a bot moves, each picture is made from the body drawn before; a small one that only
//! breathes goes through the same few again and again.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui::{App, Bounds, Corners, Global, Hsla, Pixels, RenderImage, Window};

use super::look::{Material, Shape};
use super::material::{Drawing, Drawn, Stood};
use super::motion::{Manner, Pose};
use super::paint::{paint_flat, paint_ring};
use crate::theme::BotTone;

/// What a bot wears: all of its look that isn't its face.
#[derive(Clone, Copy, Debug)]
pub struct Wears<'a> {
    pub shape: Shape,
    pub color: &'a str,
    pub material: Material,
}

/// Where a bot is in its life: how long it has moved (s), which fur and light stir with, and how
/// long until its next frame (s), none while it rests.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub clock: f32,
    pub next: f32,
}

impl Pace {
    pub const STILL: Pace = Pace { clock: 0., next: f32::INFINITY };

    /// Another frame comes so soon that this one is only passed through.
    fn moves(self) -> bool {
        self.next < 0.1
    }
}

/// A face up to this large (points) that moves gets at most this many pictures a second.
const SMALL: f32 = 66.;
const EACH: f32 = 1. / 30.;

/// How many pictures a small face that breathes goes through: all of its breath, at two places its
/// eyes look.
const BREATH: usize = 24;

/// The most pixels a picture is across. (A face larger than the window is only passed through.)
const LARGEST: f32 = 1200.;

struct Held {
    drawn: Drawn,
    shows: u64,
}

/// The pictures on screen now, by what they show.
#[derive(Default)]
struct Pictures {
    kept: HashMap<u64, Weak<Held>>,
    drawn: u64,
}

impl Global for Pictures {}

/// How many pictures were drawn since the start: for the cost's measure and the tests.
pub fn pictures_drawn(cx: &App) -> u64 {
    cx.try_global::<Pictures>().map_or(0, |pictures| pictures.drawn)
}

/// How many are kept now, and their pixels' bytes.
pub fn pictures_kept(cx: &App) -> (usize, usize) {
    let kept = cx.try_global::<Pictures>().into_iter().flat_map(|pictures| pictures.kept.values().filter_map(Weak::upgrade));
    kept.fold((0, 0), |(count, bytes), held| (count + 1, bytes + (2 * held.drawn.half as usize).pow(2) * 4))
}

/// An element's picture.
#[derive(Default)]
struct Shown {
    now: Option<Rc<Held>>,
    /// When it was drawn, on its bot's clock.
    clock: f32,
    /// While it moves: the body its pictures are made from.
    stood: Option<Stood>,
    /// While it breathes: the pictures it goes through, the last shown at the end.
    breath: VecDeque<Rc<Held>>,
}

impl Shown {
    /// Shows `held`, and hands back the images nobody shows any more. `breathes`: it keeps the last
    /// ones, as they come round again.
    fn show(&mut self, held: Option<Rc<Held>>, breathes: bool, cx: &mut App) -> Vec<Arc<RenderImage>> {
        let was = std::mem::replace(&mut self.now, held);
        if breathes {
            self.breath.retain(|kept| was.as_ref().is_none_or(|was| !Rc::ptr_eq(kept, was)));
            self.breath.extend(was);
        } else {
            self.breath.extend(was);
        }
        let over = self.breath.len().saturating_sub(if breathes { BREATH } else { 0 });
        self.breath.drain(..over).filter_map(|held| {
            let held = Rc::into_inner(held)?;
            cx.global_mut::<Pictures>().kept.remove(&held.shows);
            Some(held.drawn.picture)
        }).collect()
    }
}

/// Paints the bot (or whatever `id` names) in `bounds`, standing as `pose` says. `cutout` leaves this much of a colour around it.
#[allow(clippy::too_many_arguments)]
pub fn paint_bot(
    id: &str, bounds: Bounds<Pixels>, wears: Wears<'_>, pose: &Pose, pace: Pace, cutout: Option<(Hsla, f32)>,
    tone: &BotTone, window: &mut Window, cx: &mut App,
) {
    let Wears { shape, color, material } = wears;
    let made = paint_made(id, bounds, wears, pace, window, cx, |side, scale| Drawing::new(shape, color, material, pose, side, scale, tone), |window| {
        if let Some((background, halo)) = cutout {
            paint_ring(bounds, shape, pose, background, halo, window);
        }
    });
    if !made {
        paint_flat(bounds, shape, color, pose, cutout, tone, window);
    }
}

/// Paints what's drawn in a material, over what `under` paints. False: it's to be painted flat.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_made(
    id: &str, bounds: Bounds<Pixels>, wears: Wears<'_>, pace: Pace, window: &mut Window, cx: &mut App,
    drawing: impl FnOnce(f32, f32) -> Option<Drawing>, under: impl FnOnce(&mut Window),
) -> bool {
    if wears.material == Material::Flat {
        return false;
    }
    // Out of sight it needs no picture.
    if !window.content_mask().bounds.intersects(&bounds) {
        return true;
    }
    let side = f32::from(bounds.size.width);
    let scale = window.scale_factor().min(LARGEST / side.max(1.));
    let Some(drawing) = drawing(side, scale) else { return false };
    let key = {
        let mut key = DefaultHasher::new();
        (id, wears.shape as usize, wears.color, wears.material as usize, side.to_bits()).hash(&mut key);
        key.finish()
    };
    let shown = window.use_keyed_state(("bot-picture", key), cx, |_, cx| {
        cx.on_release(|shown: &mut Shown, cx| {
            shown.show(None, false, cx).into_iter().for_each(|image| cx.drop_image(image, None));
        })
        .detach();
        Shown::default()
    });
    let moves = pace.moves();
    let exact = drawing.shows(true);
    let shows = if moves { drawing.shows(false) } else { exact };
    let is = |held: &Rc<Held>| held.shows == shows || held.shows == exact;
    let stays = {
        let shown = shown.read(cx);
        // (Never held back for its last frame: that one stays.)
        let soon = moves && side <= SMALL && (0. ..EACH - 0.004).contains(&(pace.clock - shown.clock));
        shown.now.as_ref().is_some_and(|held| soon || is(held))
    };
    if !stays {
        let kept = {
            let kept = &cx.default_global::<Pictures>().kept;
            [exact, shows].iter().find_map(|shows| kept.get(shows)?.upgrade())
        };
        let breathes = moves && Manner::at(side) == Manner::Calm;
        let Some(over) = shown.update(cx, |shown, cx| {
            let held = match kept {
                Some(held) => held,
                None => {
                    let drawn = if moves { drawing.follow(&mut shown.stood, pace.clock)? } else { drawing.draw(pace.clock)? };
                    let held = Rc::new(Held { drawn, shows });
                    let pictures = cx.global_mut::<Pictures>();
                    pictures.kept.insert(shows, Rc::downgrade(&held));
                    pictures.drawn += 1;
                    held
                }
            };
            shown.clock = pace.clock;
            // (Nobody is told: this is the frame that shows it.)
            Some(shown.show(Some(held), breathes, cx))
        }) else { return false };
        if !over.is_empty() {
            // The frame before may still be on its way to the screen.
            window.on_next_frame(move |window, cx| over.into_iter().for_each(|image| cx.drop_image(image, Some(window))));
        }
    }
    // At rest it needs only the one it shows.
    if !moves && (shown.read(cx).stood.is_some() || !shown.read(cx).breath.is_empty()) {
        let over = shown.update(cx, |shown, cx| {
            shown.stood = None;
            let now = shown.now.clone();
            shown.now = None;
            shown.show(now, false, cx)
        });
        window.on_next_frame(move |window, cx| over.into_iter().for_each(|image| cx.drop_image(image, Some(window))));
    }
    let Some(held) = shown.read(cx).now.clone() else { return false };
    under(window);
    let at = held.drawn.bounds(bounds, scale);
    window.paint_image(at, at, Corners::default(), held.drawn.picture.clone(), 0, false).is_ok()
}

#[cfg(test)]
mod tests {
    use gpui::{Context, IntoElement, ParentElement, Render, Styled, TestAppContext, VisualTestContext, canvas, div, px, size};

    use super::*;
    use crate::bot::{Motion, State, seed_of};
    use crate::{ActiveTheme, Appearance, Theme};

    /// So many copies of one bot, each as large as `side`.
    struct Row {
        copies: usize,
        side: f32,
        material: Material,
        motion: Motion,
        clock: f32,
    }

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().children((0..self.copies).map(|copy| {
                let (pose, side, material) = (self.motion.pose(self.side), self.side, self.material);
                let pace = Pace { clock: self.clock, next: self.motion.next_frame_in(side) };
                canvas(|_, _, _| (), move |bounds, _, window, cx| {
                    let tone = cx.theme().colors.art.bot;
                    paint_bot(&format!("copy-{copy}"), bounds, Wears { shape: Shape::Bloom, color: "sky", material }, &pose, pace, None, &tone, window, cx);
                }).size(px(side))
            }))
        }
    }

    fn row(copies: usize, side: f32, material: Material, state: State, cx: &mut TestAppContext) -> (gpui::Entity<Row>, &mut VisualTestContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let motion = Motion::settled_in(seed_of("bot_ada"), "calm", state, Manner::at(side));
        let window = cx.add_window(|_, _| Row { copies, side, material, motion, clock: 0. });
        let row = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        cx.simulate_resize(size(px(600.), px(200.)));
        cx.run_until_parked();
        (row, cx)
    }

    /// Changes the row, and draws it.
    fn change(row: &gpui::Entity<Row>, cx: &mut VisualTestContext, how: impl FnOnce(&mut Row)) {
        row.update(cx, |row, cx| {
            how(row);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }

    fn pass(row: &gpui::Entity<Row>, seconds: f32, cx: &mut VisualTestContext) -> u64 {
        let before = cx.update(|_, cx| pictures_drawn(cx));
        (0..(seconds * 60.) as usize).for_each(|_| change(row, cx, |row| {
            row.motion.step(1. / 60.);
            row.clock += 1. / 60.;
        }));
        cx.update(|_, cx| pictures_drawn(cx)) - before
    }

    fn kept(cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| pictures_kept(cx).0)
    }

    #[gpui::test]
    fn copies_share_one_picture_that_goes_with_the_last(cx: &mut TestAppContext) {
        let (row, cx) = row(3, 40., Material::Plush, State::Asleep, cx);
        assert_eq!((cx.update(|_, cx| pictures_drawn(cx)), kept(cx)), (1, 1));
        change(&row, cx, |_| ());
        change(&row, cx, |row| row.copies = 1);
        assert_eq!((cx.update(|_, cx| pictures_drawn(cx)), kept(cx)), (1, 1), "drawn again only when it changes");
        change(&row, cx, |row| row.side = 24.);
        assert_eq!((cx.update(|_, cx| pictures_drawn(cx)), kept(cx)), (2, 1), "each size is drawn for itself");
        change(&row, cx, |row| row.copies = 0);
        change(&row, cx, |_| ());
        assert_eq!(kept(cx), 0, "nothing of a bot that's gone stays");
    }

    #[gpui::test]
    fn flat_colour_needs_no_picture(cx: &mut TestAppContext) {
        let (row, cx) = row(2, 52., Material::Flat, State::Working, cx);
        assert_eq!((pass(&row, 1., cx), kept(cx)), (0, 0));
        change(&row, cx, |row| row.material = Material::Matrix);
        assert_eq!(kept(cx), 1);
        change(&row, cx, |row| row.material = Material::Flat);
        change(&row, cx, |_| ());
        assert_eq!(kept(cx), 0);
    }

    #[gpui::test]
    fn a_small_bot_at_work_breathes_through_pictures_it_has(cx: &mut TestAppContext) {
        let (row, cx) = row(1, 40., Material::Sticker, State::Working, cx);
        pass(&row, 12., cx);
        let drawn = pass(&row, 30., cx);
        // (Most of them its blinks and glances: breath alone would need twelve a second.)
        assert!(drawn < 30 * 8, "{drawn} pictures in 30 seconds of 60 frames each");
        assert!(kept(cx) <= BREATH + 1, "{} kept", kept(cx));
        change(&row, cx, |row| row.motion.settle(State::Asleep));
        change(&row, cx, |_| ());
        assert_eq!(kept(cx), 1, "at rest it keeps the one it shows");
    }

    #[gpui::test]
    fn a_small_bot_up_close_gets_thirty_pictures_a_second_and_its_last_one_exact(cx: &mut TestAppContext) {
        let (row, cx) = row(1, 52., Material::Plush, State::Working, cx);
        let drawn = pass(&row, 5., cx);
        assert!((1..=160).contains(&drawn), "{drawn} pictures in 5 seconds");
        change(&row, cx, |row| row.motion.settle(State::Offline));
        let exact = |row: &Row, cx: &App| {
            let (wears, tone) = (Wears { shape: Shape::Bloom, color: "sky", material: Material::Plush }, cx.theme().colors.art.bot);
            Drawing::new(wears.shape, wears.color, wears.material, &row.motion.pose(52.), 52., 2., &tone).unwrap().shows(true)
        };
        let shows = row.update(cx, |row, cx| exact(row, cx));
        let on_screen: Vec<u64> = cx.update(|_, cx| cx.global::<Pictures>().kept.iter().filter(|(_, held)| held.upgrade().is_some()).map(|(shows, _)| *shows).collect());
        assert_eq!(on_screen, [shows], "what stays is drawn as it stands, not made from the last");
    }
}
