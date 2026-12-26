//! How large a mark looks, measured from its picture, so a provider's logo can stand among bots'
//! faces at one size by eye. Every logo is framed differently: some fill their square to the edge,
//! some are a thin line in it, some are wide. What the eye takes for a logo's size is the room it
//! encloses (its hull), not its square.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, AssetSource, DevicePixels, Hsla, IntoElement, ParentElement, Pixels, Point, SharedString, Styled, canvas, div, point, px, size, svg};

/// The side a mark is measured at.
const SIDE: usize = 96;
/// The room a logo encloses, of what a round bot of the same size covers. Less than all of it: a
/// logo is one bright colour with corners, and looks larger than a bot of the same area.
const ROOM: f32 = 0.66;
/// The most a logo reaches across, of a bot's body: a wide one doesn't get longer than this.
const REACH: f32 = 0.9;
/// How much of its square a bot's body reaches across.
const BODY: f32 = 0.98;
/// The least of a pixel that counts as seen, of 255.
const SEEN: u8 = 96;
/// The same for a faint part of a logo, which counts only where it reaches further out than the
/// rest by [`SPILLS`] of the square: else it's a soft edge.
const FAINT: u8 = 20;
const SPILLS: f32 = 0.05;
/// The least height, of its face's, a logo can be told apart at: 6 px in a small face of 16. A
/// maker's name written out gets lower than this when it's no longer than a face is wide.
const READS: f32 = 0.37;

/// A mark's outline, and the size it's drawn at to look as large as a face of size 1.
#[derive(Debug, Clone)]
pub struct Sight {
    /// The square its artwork is drawn in, for a face of 1.
    pub square: f32,
    /// The middle of what's seen of it, from its square's own (as a part of the square).
    middle: (f32, f32),
    /// What encloses it, from the face's middle, for a face of 1.
    hull: Vec<(f32, f32)>,
}

impl Sight {
    /// From how much of each pixel is covered, those of more than `least` seen.
    fn of(side: usize, least: u8, alpha: impl Fn(usize, usize) -> u8) -> Option<Self> {
        let mut edge = Vec::new();
        for y in 0..side {
            let covered = |x: &usize| alpha(*x, y) > least;
            if let (Some(left), Some(right)) = ((0..side).find(covered), (0..side).rfind(covered)) {
                for y in [y, y + 1] {
                    edge.extend([(left as f32, y as f32), (right as f32 + 1., y as f32)]);
                }
            }
        }
        let hull = hull(edge);
        if hull.len() < 3 {
            return None;
        }
        let side = side as f32;
        let (mut l, mut t, mut r, mut b) = (side, side, 0f32, 0f32);
        let mut twice = 0.;
        for (ix, &(x, y)) in hull.iter().enumerate() {
            let next = hull[(ix + 1) % hull.len()];
            twice += x * next.1 - next.0 * y;
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
        }
        let area = twice.abs() / 2. / (side * side);
        let across = (r - l).max(b - t) / side;
        let body = std::f32::consts::PI * (BODY / 2.).powi(2);
        let square = (body * ROOM / area).sqrt().min(BODY * REACH / across);
        let middle = ((l + r) / 2. / side - 0.5, (t + b) / 2. / side - 0.5);
        let hull = hull.into_iter().map(|(x, y)| ((x / side - 0.5 - middle.0) * square, (y / side - 0.5 - middle.1) * square)).collect();
        Some(Self { square, middle, hull })
    }

    /// Its outline grown by `by`, in a face of `face` centred on `at`.
    fn grown(&self, at: Point<Pixels>, face: f32, by: f32) -> Vec<Point<Pixels>> {
        const TURNS: usize = 16;
        let points = self.hull.iter().flat_map(|&(x, y)| {
            (0..TURNS).map(move |turn| {
                let (sin, cos) = (std::f32::consts::TAU * turn as f32 / TURNS as f32).sin_cos();
                (x * face + cos * by, y * face + sin * by)
            })
        });
        hull(points.collect()).into_iter().map(|(x, y)| at + point(px(x), px(y))).collect()
    }
}

/// The convex outline of `points`.
fn hull(mut points: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let half = |points: &mut dyn Iterator<Item = (f32, f32)>| {
        let mut side: Vec<(f32, f32)> = Vec::new();
        for p in points {
            while let [.., a, b] = side[..] && (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) <= 0. {
                side.pop();
            }
            side.push(p);
        }
        side.pop();
        side
    };
    let mut around = half(&mut points.iter().copied());
    around.extend(half(&mut points.iter().rev().copied()));
    around
}

/// How much of each pixel of the mark at `path` is covered.
fn picture(path: &'static str, cx: &App) -> Option<Vec<u8>> {
    let bytes = crate::icon::Assets.load(path).ok()??;
    let side = DevicePixels(SIDE as i32);
    let renderer = cx.svg_renderer();
    let image = renderer.render_parsed(&renderer.parse_svg(&bytes).ok()?, gpui::SvgSize::ExactSize(size(side, side))).ok()?;
    Some(image.as_bytes(0)?.iter().skip(3).step_by(4).copied().collect())
}

/// How far the pixels of more than `least` reach: left, top, right and bottom.
fn reach(alpha: &[u8], least: u8) -> [f32; 4] {
    let mut reach = [1f32, 1., 0., 0.];
    for (ix, _) in alpha.iter().enumerate().filter(|(_, alpha)| **alpha > least) {
        let (x, y, one) = ((ix % SIDE) as f32 / SIDE as f32, (ix / SIDE) as f32 / SIDE as f32, 1. / SIDE as f32);
        reach = [reach[0].min(x), reach[1].min(y), reach[2].max(x + one), reach[3].max(y + one)];
    }
    reach
}

thread_local! {
    static MEASURED: RefCell<HashMap<&'static str, Option<Rc<Sight>>>> = RefCell::default();
}

/// How the mark at `path` is seen; measured once.
pub fn sight(path: &'static str, cx: &App) -> Option<Rc<Sight>> {
    if let Some(seen) = MEASURED.with_borrow(|seen| seen.get(path).cloned()) {
        return seen;
    }
    let measured = picture(path, cx).and_then(|alpha| {
        let spills = reach(&alpha, SEEN).into_iter().zip(reach(&alpha, FAINT)).any(|(seen, faint)| (seen - faint).abs() > SPILLS);
        Sight::of(SIDE, if spills { FAINT } else { SEEN }, |x, y| alpha[y * SIDE + x]).map(Rc::new)
    });
    MEASURED.with_borrow_mut(|seen| seen.insert(path, measured.clone()));
    measured
}

/// Whether the mark at `path` can be told among small faces. It goes by its shape alone, so a logo
/// is the same wherever its face shows.
pub fn reads(path: &'static str, cx: &App) -> bool {
    sight(path, cx).is_some_and(|sight| {
        let (top, bottom) = sight.hull.iter().fold((0f32, 0f32), |(top, bottom), &(_, y)| (top.min(y), bottom.max(y)));
        bottom - top >= READS
    })
}

/// The mark at `path`, as large by eye as a bot's face of `face`, in the middle of a square of that.
pub fn matched(path: &'static str, face: Pixels, color: Hsla, cx: &App) -> gpui::Div {
    let slot = div().relative().flex_none().size(face);
    let Some(sight) = sight(path, cx) else {
        return slot.child(svg().path(SharedString::from(path)).size(face).text_color(color));
    };
    let square = face * sight.square;
    let from = |middle: f32| (face - square) / 2. - square * middle;
    slot.child(svg().path(SharedString::from(path)).absolute().left(from(sight.middle.0)).top(from(sight.middle.1)).size(square).text_color(color))
}

/// What goes under a [`matched`] mark that lies over another face: its outline, `gap` larger, in
/// the `color` of what's behind both, as around a bot. It fills its parent, the mark's own square.
pub fn outline(path: &'static str, gap: f32, color: Hsla, cx: &App) -> Option<impl IntoElement + use<>> {
    let sight = sight(path, cx)?;
    Some(canvas(|_, _, _| (), move |bounds, _, window, _| {
        let outline = sight.grown(bounds.center(), f32::from(bounds.size.width), gap);
        let mut path = gpui::PathBuilder::fill();
        path.add_polygon(&outline, true);
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }).size_full())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icon::Assets;

    /// Every logo Kuvo has, in a bot's place: none reaches past the bot's body, covers more than it,
    /// or stands off its middle.
    #[gpui::test]
    fn every_logo_stays_within_the_face_it_stands_for(cx: &mut gpui::TestAppContext) {
        let logos: Vec<_> = Assets.list("marks/").unwrap().into_iter().filter(|path| path.ends_with(".svg")).collect();
        assert!(logos.len() > 300);
        cx.update(|cx| for path in logos {
            let path: &'static str = Box::leak(path.to_string().into_boxed_str());
            let seen = sight(path, cx).unwrap_or_else(|| panic!("{path} is empty"));
            let (l, t, r, b) = seen.hull.iter().fold((0f32, 0f32, 0f32, 0f32), |(l, t, r, b), &(x, y)| (l.min(x), t.min(y), r.max(x), b.max(y)));
            assert!((r - l).max(b - t) <= BODY * REACH + 0.001, "{path}: {l} {t} {r} {b}");
            assert!((l + r).abs() < 0.001 && (t + b).abs() < 0.001, "{path}: {l} {t} {r} {b}");
            // (Its faint parts too: none lies over the face beside it.)
            let [l, t, r, b] = reach(&picture(path, cx).unwrap(), FAINT);
            for (at, middle) in [(l, seen.middle.0), (r, seen.middle.0), (t, seen.middle.1), (b, seen.middle.1)] {
                assert!(((at - 0.5 - middle) * seen.square).abs() <= 0.51, "{path} spills: {l} {t} {r} {b}");
            }
        });
    }

    /// Decided by how it measures: a name written out can't be read in a small face, a wide logo can.
    #[gpui::test]
    fn a_name_written_out_does_not_read_in_a_small_face(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for path in ["marks/claude.svg", "marks/codex.svg", "marks/antigravity.svg", "marks/providers/alibaba.svg", "marks/providers/groq.svg"] {
                assert!(reads(path, cx), "{path}");
            }
            for path in ["marks/providers/crusoe.svg", "marks/providers/aigrow.svg", "marks/providers/munito.svg", "marks/providers/hpc-ai.svg"] {
                assert!(!reads(path, cx), "{path}");
            }
        });
    }
}
