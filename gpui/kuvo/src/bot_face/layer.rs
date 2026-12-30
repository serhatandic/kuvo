//! The live faces of the sidebar's list, drawn by a view of their own that lies over it: as one blinks
//! only the faces are drawn anew, and the list is reused as it was last drawn. A row leaves room for its
//! face and says where that is as it's laid out; the layer comes after the list in the same frame, so a
//! face is never drawn where its row was before.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Bounds, ContentMask, Context, Entity, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString, Styled, Window, canvas, div,
};
use kuvo_box::areas::Look;

/// Where each row was drawn last, by its key.
pub(crate) type RowBounds = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

/// What lies over a face at its corner. It's drawn after the face, so by the layer too.
#[derive(Clone)]
pub(crate) struct OverFace {
    /// The row it belongs to: where it is, and the group its hover and press are told by.
    pub rows: RowBounds,
    pub row: String,
    pub group: SharedString,
    pub draw: Rc<dyn Fn(&App) -> AnyElement>,
    /// How far it reaches past the face's own square.
    pub out: Pixels,
}

struct Place {
    id: String,
    look: Look,
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    over: Option<OverFace>,
}

type Places = Rc<RefCell<Vec<Place>>>;

/// Each face as it was last painted: whose, where, and what of its list could be seen. For tests.
type Painted = Rc<RefCell<Vec<(String, Bounds<Pixels>, Bounds<Pixels>)>>>;

/// The faces of one list, and the view that draws them.
#[derive(Clone)]
pub(crate) struct FaceLayer {
    places: Places,
    view: Entity<Drawn>,
    #[cfg(feature = "stand-in")]
    painted: Painted,
}

impl FaceLayer {
    pub(crate) fn new(cx: &mut App) -> Self {
        let (places, painted) = (Places::default(), Painted::default());
        Self {
            view: cx.new(|_| Drawn { places: places.clone(), painted: painted.clone() }),
            places,
            #[cfg(feature = "stand-in")]
            painted,
        }
    }

    #[cfg(feature = "stand-in")]
    pub(crate) fn painted(&self) -> Vec<(String, Bounds<Pixels>, Bounds<Pixels>)> {
        self.painted.borrow().clone()
    }

    /// The list is laid out again: its rows say anew where their faces are.
    pub(crate) fn clear(&self) {
        self.places.borrow_mut().clear();
    }

    /// The room for the face of `id` in its row.
    pub(crate) fn room(&self, id: &str, look: &Look, size: Pixels, over: Option<OverFace>) -> AnyElement {
        let (places, id, look) = (self.places.clone(), id.to_owned(), look.clone());
        let room = canvas(
            move |bounds, window, _| {
                let mut places = places.borrow_mut();
                places.retain(|place| place.id != id);
                places.push(Place { id, look, bounds, mask: window.content_mask(), over });
            },
            |_, (), _, _| {},
        );
        div().flex_none().size(size).child(room.size(size)).into_any_element()
    }

    /// The layer itself: goes right after the list, in the same box.
    pub(crate) fn over(&self) -> AnyElement {
        div().absolute().inset_0().child(self.view.clone()).into_any_element()
    }
}

pub(crate) struct Drawn {
    places: Places,
    painted: Painted,
}

impl Render for Drawn {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (places, drawn, painted) = (self.places.clone(), self.places.clone(), self.painted.clone());
        canvas(
            // (The list has been laid out by now, or is as it was.)
            move |_, window, cx| {
                places.borrow().iter().filter(|place| place.mask.bounds.intersects(&reach(place))).filter_map(|place| {
                    let over = place.over.as_ref()?;
                    let row = *over.rows.borrow().get(&over.row)?;
                    let corner = place.bounds.bottom_right() - row.origin;
                    let mark = div().absolute().right(row.size.width - corner.x - over.out).bottom(row.size.height - corner.y - over.out).child((over.draw)(cx));
                    // (As large as the row, for the mark to be hovered and pressed with it.)
                    let mut mark = div().id(over.group.clone()).group(over.group.clone()).relative().w(row.size.width).h(row.size.height).child(mark).into_any_element();
                    window.with_content_mask(Some(place.mask.clone()), |window| mark.prepaint_as_root(row.origin, row.size.into(), window, cx));
                    Some((place.id.clone(), mark))
                }).collect::<HashMap<_, _>>()
            },
            move |_, mut marks, window, cx| {
                if cfg!(feature = "stand-in") {
                    *painted.borrow_mut() = drawn.borrow().iter().map(|place| (place.id.clone(), place.bounds, place.mask.bounds)).collect();
                }
                for place in drawn.borrow().iter() {
                    window.with_content_mask(Some(place.mask.clone()), |window| {
                        super::paint_live(&place.id, &place.look, f32::from(place.bounds.size.width), 0., place.bounds, window, cx);
                        if let Some(mark) = marks.get_mut(&place.id) {
                            mark.paint(window, cx);
                        }
                    });
                }
            },
        )
        .size_full()
    }
}

/// All a place draws on: its face and what's over it.
fn reach(place: &Place) -> Bounds<Pixels> {
    place.bounds.dilate(place.over.as_ref().map_or(gpui::px(0.), |over| over.out))
}

/// A bot's live face where everything around it is drawn with it anyway: as it moves, only this view
/// says so, and what's kept beside it stays kept.
pub(crate) struct LoneFace {
    face: Rc<RefCell<Option<(String, Look, Pixels)>>>,
    view: Entity<LoneFaceView>,
}

pub(crate) struct LoneFaceView(Rc<RefCell<Option<(String, Look, Pixels)>>>);

impl LoneFace {
    pub(crate) fn new(cx: &mut App) -> Self {
        let face = Rc::default();
        Self { view: cx.new(|_| LoneFaceView(Rc::clone(&face))), face }
    }

    pub(crate) fn draw(&self, id: &str, look: &Look, size: Pixels) -> AnyElement {
        *self.face.borrow_mut() = Some((id.to_owned(), look.clone(), size));
        div().flex_none().size(size).child(self.view.clone()).into_any_element()
    }
}

impl Render for LoneFaceView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().children(self.0.borrow().as_ref().map(|(id, look, size)| super::bot_face(id, look, *size)))
    }
}
