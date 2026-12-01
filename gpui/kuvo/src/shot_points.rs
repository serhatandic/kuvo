//! Where named marks were drawn, for the shots binary to rest the pointer on one (a tooltip's
//! screen). Only in shots builds: elsewhere `capture` hands the element back as it was.

use gpui::Div;

#[cfg(feature = "shots")]
#[derive(Default)]
pub struct ShotPoints(pub std::cell::RefCell<std::collections::HashMap<String, gpui::Bounds<gpui::Pixels>>>);

#[cfg(feature = "shots")]
impl gpui::Global for ShotPoints {}

/// Keeps where `element`'s last child is drawn under `name`, while the shots ask for them.
#[cfg(feature = "shots")]
pub fn capture(name: String, element: Div) -> Div {
    element.on_children_prepainted(move |children, _, cx| {
        if let (Some(points), Some(bounds)) = (cx.try_global::<ShotPoints>(), children.last()) {
            points.0.borrow_mut().insert(name.clone(), *bounds);
        }
    })
}

#[cfg(not(feature = "shots"))]
pub fn capture(_name: String, element: Div) -> Div {
    element
}
