//! Where everything in the opening stands, in a window of a size: Chief over a headline and a line
//! of his, and under them the example or the plans; and where the first jobs stand in his chat, once
//! the app has closed around him.

use kuvo_ui::{
    plan_tile::TILE,
    stage::{Place, lerp},
};

pub const GAP: f32 = 14.;
/// Between two rows of plans.
const ROWS: f32 = 10.;
/// The widest the plans get.
const WALL: f32 = 940.;
/// How wide the example is at the app's own size: its three stand in the plans' columns.
const OWN: f32 = 866.;
/// How tall what's said in it is, and how much larger while it's by itself.
const SAID: f32 = 37.;
const ALONE: f32 = 1.5;
const ALONE_SMALL: f32 = 1.3;
/// Between two of the three in a small window.
const LIST: f32 = 6.;
/// How tall its question is.
pub const ASK: f32 = 172.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lay {
    pub w: f32,
    pub h: f32,
    /// How much larger than usual the person has their text.
    pub text: f32,
    /// A small window: what's side by side elsewhere is a list.
    pub small: bool,
    /// Chief: how large he is, and where the middle of his face is.
    pub head: f32,
    pub head_y: f32,
    /// How large he is from as near as it gets: he fills the window.
    pub near: f32,
    pub title_y: f32,
    pub line_y: f32,
    /// The example, `k` times the app's own size and `wide`: what's said (and where it stands by
    /// itself before anyone is at work), the three pieces of work (and how tall they are once they're
    /// done and folded), the question.
    pub k: f32,
    pub wide: f32,
    pub said_y: f32,
    pub alone_y: f32,
    pub cards_y: f32,
    pub card_h: f32,
    pub folded: f32,
    pub ask_y: f32,
    pub wall_y: f32,
}

impl Lay {
    pub fn of(w: f32, h: f32, text: f32) -> Lay {
        let near = 1760. * (w / 1240.).max(h / 820.);
        if h < 640. || w < 960. {
            let low = ((h - 480.) * 0.18).max(0.);
            let title_y = 108. + low;
            let line_y = title_y + 34. * text;
            let (said_y, card_h) = (title_y + 38. * text, 52. * text);
            let cards_y = said_y + 56. * text;
            // (The question takes their place, a little higher where it wouldn't have the room.)
            let ask_y = cards_y.min(h - 67. - ASK * text);
            let alone_y = cards_y + (card_h * 3. + LIST * 2.) * 0.34 - SAID * text * ALONE_SMALL / 2.;
            return Lay { w, h, text, small: true, head: 56., head_y: 74. + low, near, title_y, line_y, k: text, wide: (w - 48.).min(620.), said_y, alone_y, cards_y, card_h, folded: card_h, ask_y, wall_y: line_y + 48. * text };
        }
        // (In a large window all of it stands a little lower, together, and the example is larger, as
        // it is with larger text: as far as all of it is in the window.)
        let low = ((h - 820.) * 0.2).max(0.);
        let most = ((h - low - 240.) / 401.).min(1.83);
        let wide = (w * 0.758).max(OWN * text).min(OWN * most).max(WALL).min(w - 80.);
        let k = (wide / OWN).min(most);
        let title_y = 200. + low;
        let line_y = title_y + 46. * text;
        let said_y = title_y - 6. + 49.2 * k;
        let cards_y = said_y + 59.5 * k;
        let (card_h, folded) = (292. * k, 62. * k);
        let alone_y = cards_y + card_h * 0.34 - SAID * k * ALONE / 2.;
        Lay { w, h, text, small: false, head: 120., head_y: 122. + low, near, title_y, line_y, k, wide, said_y, alone_y, cards_y, card_h, folded, ask_y: cards_y + folded + 22. * k, wall_y: line_y + 58. * text }
    }

    pub fn mid(&self) -> f32 {
        self.w / 2.
    }

    /// Where what's said in the example is, `up` of the way from by itself to over the work, and how
    /// many times the app's own size.
    pub fn said(&self, up: f32) -> (f32, f32) {
        let alone = if self.small { ALONE_SMALL } else { ALONE };
        (lerp(self.alone_y, self.said_y, up), self.k * lerp(alone, 1., up))
    }

    /// How wide one of the example's three is.
    pub fn work_w(&self) -> f32 {
        if self.small { self.wide } else { (self.wide - self.gap() * 2.) / 3. }
    }

    fn gap(&self) -> f32 {
        GAP * (self.wide / WALL).max(1.)
    }

    /// The example's three pieces of work, `folds` of the way folded.
    pub fn work(&self, ix: usize, folds: f32) -> Place {
        let (w, ix) = (self.work_w(), ix as f32);
        if self.small {
            return Place::new(self.mid() - w / 2., self.cards_y + (self.card_h + LIST) * ix, w, self.card_h);
        }
        Place::new(self.mid() - self.wide / 2. + (w + self.gap()) * ix, self.cards_y, w, lerp(self.card_h, self.folded, folds))
    }

    pub fn wall_w(&self) -> f32 {
        (self.w - if self.small { 48. } else { 80. }).min(WALL)
    }

    /// The plans, by rows.
    pub fn across(&self) -> usize {
        match self.wall_w() {
            w if w < 460. * self.text => 1,
            _ if self.small => 2,
            _ => 3,
        }
    }

    pub fn tile_h(&self) -> f32 {
        TILE * self.text
    }

    /// The place of a plan on the window, before anything scrolled.
    pub fn tile(&self, ix: usize) -> Place {
        let across = self.across();
        let w = (self.wall_w() - (across - 1) as f32 * GAP) / across as f32;
        let (column, row) = ((ix % across) as f32, (ix / across) as f32);
        Place::new(self.mid() - self.wall_w() / 2. + (w + GAP) * column, self.wall_y + (self.tile_h() + ROWS) * row, w, self.tile_h())
    }

    pub fn tiles_h(&self, count: usize) -> f32 {
        let rows = count.div_ceil(self.across()) as f32;
        (rows * (self.tile_h() + ROWS) - ROWS).max(0.)
    }

    /// The widest his sentence gets over them.
    pub fn line_w(&self) -> f32 {
        if self.small { self.wall_w() } else { self.wall_w().min(860.) }
    }
}

/// The first jobs in his chat, which is `room` wide from `x` on: he and his words where they were,
/// in the chat's middle now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jobs {
    pub lay: Lay,
    pub x: f32,
    pub room: f32,
    /// One under the other, a line each: there's no room for three side by side.
    pub listed: bool,
    y: f32,
    h: f32,
}

/// The least a card needs for its title.
const CARD: f32 = 236.;
/// A first job's card, and one on a line.
const JOB: f32 = 206.;
const JOB_LINE: f32 = 52.;

impl Jobs {
    pub fn of(lay: Lay, x: f32, room: f32) -> Jobs {
        let listed = lay.small || (room.min(WALL + 80.) - 80. - 2. * GAP) / 3. < CARD * lay.text;
        let y = lay.line_y + if lay.small { 46. } else { 56. } * lay.text;
        Jobs { lay, x, room, listed, y, h: if listed { JOB_LINE } else { JOB } * lay.text }
    }

    /// The middle of the chat.
    pub fn mid(&self) -> f32 {
        self.x + self.room / 2.
    }

    pub fn line_w(&self) -> f32 {
        (self.room - 48.).min(640.)
    }

    pub fn card(&self, ix: usize) -> Place {
        let ix = ix as f32;
        if self.listed {
            let w = (self.room - 48.).min(620.);
            return Place::new(self.mid() - w / 2., self.y + (self.h + 6.) * ix, w, self.h);
        }
        let w = ((self.room - 80.).min(WALL) - 2. * GAP) / 3.;
        Place::new(self.mid() - (w * 3. + GAP * 2.) / 2. + (w + GAP) * ix, self.y, w, self.h)
    }

    /// Where the cards end.
    pub fn end(&self) -> f32 {
        let last = self.card(2);
        last.y + last.h
    }

    /// The room under them, before what's said in the chat.
    pub fn under(&self) -> f32 {
        if self.lay.small { 10. } else { 24. }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows from the smallest to a large screen's, at every text size.
    fn windows() -> impl Iterator<Item = Lay> {
        [(720., 480.), (720., 900.), (900., 700.), (960., 640.), (1100., 700.), (1240., 820.), (1440., 900.), (1728., 1080.), (2560., 1440.)]
            .into_iter()
            .flat_map(|(w, h)| [0.92, 1., 1.08, 1.2].map(|text| Lay::of(w, h, text)))
    }

    #[test]
    fn everything_of_the_example_is_in_the_window() {
        for lay in windows() {
            let (first, last) = (lay.work(0, 0.), lay.work(2, 0.));
            assert!(first.x >= 20. && last.x + last.w <= lay.w - 20., "{lay:?}");
            assert!(last.y + last.h <= lay.h - 40., "{lay:?}");
            // The question, and the line under it.
            assert!(lay.ask_y + ASK * lay.k + 20. <= lay.h - 46., "{lay:?}");
            assert!(lay.said_y + SAID * lay.k < lay.cards_y.min(lay.ask_y), "{lay:?}");
            // What's said, while it's by itself.
            let (alone_y, k) = lay.said(0.);
            assert!(alone_y > lay.said_y && alone_y + SAID * k < lay.h - 60., "{lay:?}");
            assert!(lay.head_y + lay.head / 2. <= lay.title_y, "{lay:?}");
        }
    }

    #[test]
    fn chief_fills_the_window_from_near() {
        // (With some to spare: he moves a little while he's there.)
        for lay in windows() {
            let corner = (lay.w / 2.).hypot(lay.h * 0.53);
            assert!(kuvo_ui::bot::paint::radius(lay.near) > corner * 1.08, "{lay:?}: {corner}");
        }
    }

    /// The example's three stand in the plans' columns, and there's room beside them; in a large window,
    /// or with larger text, they're larger.
    #[test]
    fn the_example_is_as_wide_as_the_plans() {
        for lay in [Lay::of(1240., 820., 1.), Lay::of(960., 640., 1.)] {
            for ix in 0..3 {
                let (work, tile) = (lay.work(ix, 0.), lay.tile(ix));
                assert!((work.x - tile.x).abs() < 0.01 && (work.w - tile.w).abs() < 0.01, "{lay:?}");
            }
        }
        let wide = |w: f32, h: f32, text: f32| Lay::of(w, h, text).wide / w;
        assert!(wide(1728., 1080., 1.) > 0.7 && wide(1728., 1080., 1.) < 0.8);
        assert!(Lay::of(1240., 820., 1.2).k >= 1.2 && wide(1240., 820., 1.2) < 0.9);
    }

    #[test]
    fn plans_stand_side_by_side_as_the_window_has_room() {
        let lay = Lay::of(1240., 820., 1.);
        assert_eq!([lay.tile(0), lay.tile(4)], [Place::new(150., 304., 304., 60.), Place::new(468., 374., 304., 60.)]);
        assert_eq!((lay.across(), lay.tiles_h(9), lay.tiles_h(4), lay.tiles_h(0)), (3, 200., 130., 0.));
        assert_eq!(Lay::of(720., 480., 1.).across(), 2);
    }
}
