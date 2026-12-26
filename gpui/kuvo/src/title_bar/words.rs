//! The title in the title bar and what stands with it, in the room the bar's buttons leave. The
//! title is what has to be read, so what matters least gives way to it: first where it is, then
//! what's after it, a step at a time. It's cut once nothing but the last of these is left, and that
//! and a bot's face go too where the title would be too short to know it by. The way up from a page
//! never goes: it's said by its mark where the title needs the room of its name.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Size, Style, Window, point, px, relative, size,
};
use kuvo_ui::theme::{scaled, space};

/// How much of a long title is enough to know it by: what's after it stays while it has this much.
pub const READABLE: Pixels = px(96.);
/// The least of where it is that's worth showing.
const BESIDE: Pixels = px(40.);
/// How much of a long title is enough beside the name of where it leads up to.
const BESIDE_UP: Pixels = px(192.);
const GAP: Pixels = space::S2;

#[derive(Default)]
pub struct Words {
    pub face: Option<AnyElement>,
    /// The ways to draw the way up from this page, before its title, the widest first. One is drawn.
    pub up: Vec<AnyElement>,
    pub title: Option<AnyElement>,
    pub beside: Option<AnyElement>,
    /// The ways to draw what's after them, the widest first. One is drawn.
    pub after: Vec<AnyElement>,
    /// What's after them has something open under it, so one of its ways stays.
    pub after_stays: bool,
}

/// What's drawn, left to right.
pub struct Drawn(Vec<AnyElement>);

fn measured(element: &mut AnyElement, width: AvailableSpace, window: &mut Window, cx: &mut App) -> Size<Pixels> {
    let measured = element.layout_as_root(size(width, AvailableSpace::MinContent), window, cx);
    size(measured.width.ceil(), measured.height)
}

impl Element for Words {
    type RequestLayoutState = ();
    type PrepaintState = Drawn;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let style = Style {
            flex_grow: 1.,
            flex_shrink: 1.,
            flex_basis: relative(0.).into(),
            min_size: size(px(0.).into(), gpui::Length::Auto),
            size: size(gpui::Length::Auto, px(super::HEIGHT).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Drawn {
        let whole = AvailableSpace::MaxContent;
        let mut face = self.face.take().map(|mut face| {
            let size = measured(&mut face, whole, window, cx);
            (face, size)
        });
        let beside_face = face.as_ref().map_or(px(0.), |(_, size)| size.width + GAP);
        let mut room = bounds.size.width - beside_face;
        let mut title = self.title.take().map(|mut title| {
            let size = measured(&mut title, whole, window, cx);
            (title, size)
        });
        let wants = title.as_ref().map_or(px(0.), |(_, size)| size.width);

        // The widest way up that leaves the title whole, or enough of it, else the last.
        let mut up = None;
        for mut way in self.up.drain(..) {
            let size = measured(&mut way, whole, window, cx);
            let left = room - size.width - GAP;
            up = Some((way, size));
            if wants <= left || left >= scaled(BESIDE_UP) {
                break;
            }
        }
        room -= up.as_ref().map_or(px(0.), |(_, size)| size.width + GAP);

        // The widest way that leaves the title whole, else the last.
        let mut left = room;
        let mut after = None;
        let mut gave_way = false;
        for mut way in self.after.drain(..) {
            let size = measured(&mut way, whole, window, cx);
            left = room - size.width - GAP;
            after = Some((way, size));
            if wants <= left {
                break;
            }
            gave_way = true;
        }
        if wants > left && left < scaled(READABLE) && !self.after_stays {
            after = None;
            left = room;
        }
        if wants > left && left < scaled(READABLE) && face.take().is_some() {
            left += beside_face;
            gave_way = true;
        }

        if let Some((title, size)) = &mut title
            && wants > left
        {
            *size = measured(title, AvailableSpace::Definite(left.max(px(0.))), window, cx);
        }
        let beside = self.beside.take().filter(|_| !gave_way).and_then(|mut beside| {
            let rest = left - if wants > px(0.) { wants + GAP } else { px(0.) };
            let mut size = measured(&mut beside, whole, window, cx);
            if size.width > rest {
                if rest < scaled(BESIDE) {
                    return None;
                }
                size = measured(&mut beside, AvailableSpace::Definite(rest), window, cx);
            }
            Some((beside, size))
        });

        let mut x = bounds.left();
        let drawn = face.into_iter().chain(up).chain(title).chain(beside).chain(after).map(|(mut element, size)| {
            element.prepaint_at(point(x, bounds.top() + ((bounds.size.height - size.height) / 2.).round()), window, cx);
            x += size.width + GAP;
            element
        });
        Drawn(drawn.collect())
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), drawn: &mut Drawn, window: &mut Window, cx: &mut App) {
        for element in &mut drawn.0 {
            element.paint(window, cx);
        }
    }
}
