//! A group chat's row in the Bots sidebar starts with its bots' faces: up to three, overlapping
//! left to right in the chat's own member order (the left-most on top), and "+N" in the third
//! place when there are more. The faces always take the same width, so every chat's name starts
//! at the same x. Faces are drawn at rest, never animated.

use gpui::{AnyElement, App, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, canvas, div, px};
use kuvo_box::areas::{Group, Look};
use kuvo_box::groups::GroupMember;
use kuvo_ui::bot::paint::paint_profile_bot_cutout;
use kuvo_ui::bot::{Motion, Shape, State, seed_of};
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, theme::{MEDIUM, radius}};

use crate::areas::{Bots, unknown_bot_look};

const FACE: f32 = 20.;
/// How far each next face starts from the one before it.
const STEP: f32 = 12.;
const PLACES: usize = 3;
/// Where "+N" starts: past the second face, under its edge only a little, so the "+" shows.
const MORE_AT: f32 = STEP + FACE - 3.;
/// The faces' width, the same for every chat: three faces, or two and "+N".
pub const WIDTH: Pixels = px(MORE_AT + FACE);
/// The row's colour drawn around a face that overlaps the next, so the two read apart.
const HALO: f32 = 1.6;

/// One place in a chat's faces.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Face { id: String, look: Look },
    /// How many bots more than the faces shown.
    More(usize),
}

/// A chat's places, in its member order: every member's face up to three; past that, two faces
/// and "+N" for the rest.
pub fn places(members: &[GroupMember], bots: &Bots) -> Vec<Place> {
    let face = |member: &GroupMember| Place::Face { id: member.id.clone(), look: look_of(member, bots) };
    if members.len() <= PLACES {
        return members.iter().map(face).collect();
    }
    let shown = PLACES - 1;
    members.iter().take(shown).map(face).chain([Place::More(members.len() - shown)]).collect()
}

/// How a member looks: as the chat lists it, else as the bots list has that bot (here or on
/// another computer), else a neutral face.
fn look_of(member: &GroupMember, bots: &Bots) -> Look {
    member
        .look
        .clone()
        .or_else(|| bots.bots.iter().find(|bot| bot.id == member.id).map(|bot| bot.look.clone()))
        .or_else(|| bots.elsewhere.iter().find(|bot| bot.id == member.id).and_then(|bot| bot.look.clone()))
        .unwrap_or_else(unknown_bot_look)
}

/// The faces of `group`'s bots, `WIDTH` wide, ringed in `row` (the row's colour) where they overlap.
pub fn faces(group: &Group, bots: &Bots, row: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = group.id.clone();
    let slot = div().debug_selector(move || format!("group-{id}-faces")).relative().flex_none().w(WIDTH).h(px(FACE));
    let places = places(&group.members, bots);
    if places.is_empty() {
        return slot.flex().items_center().child(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)).into_any_element();
    }
    let last = places.len() - 1;
    // Drawn right to left, so each face lies over the one after it.
    let children = places.into_iter().enumerate().rev().map(|(ix, place)| {
        let at = div().absolute().top_0().size(px(FACE));
        let group = group.id.clone();
        match place {
            Place::More(more) => at
                .left(px(MORE_AT))
                .pl(px(2.))
                .debug_selector(move || format!("group-{group}-more-{more}"))
                .rounded(radius::PILL)
                .bg(c.sunken)
                .border_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .font_weight(MEDIUM)
                .text_color(c.text_muted)
                .child(format!("+{}", more.min(99)))
                .into_any_element(),
            Place::Face { id, look } => {
                let pose = Motion::settled_in(seed_of(&id), &look.face, State::Idle).pose(FACE);
                let shape = Shape::of(&look.shape);
                let halo = (ix < last).then_some((row, HALO));
                at.left(px(ix as f32 * STEP))
                    .debug_selector(move || format!("group-{group}-face-{id}"))
                    .child(
                        canvas(|_, _, _| (), move |bounds, _, window, cx| {
                            paint_profile_bot_cutout(bounds, shape, &look.color, &pose, halo, cx.theme().appearance.is_dark(), window)
                        })
                        .size_full(),
                    )
                    .into_any_element()
            }
        }
    });
    slot.children(children).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, look: Option<Look>) -> GroupMember {
        serde_json::from_value(serde_json::json!({ "id": id, "name": id, "look": look.map(|l| serde_json::json!({ "color": l.color, "shape": l.shape, "face": l.face })) })).unwrap()
    }

    fn sky() -> Look {
        Look { color: "sky".into(), shape: "round".into(), face: "calm".into() }
    }

    fn ids(places: &[Place]) -> Vec<String> {
        places
            .iter()
            .map(|place| match place {
                Place::Face { id, .. } => id.clone(),
                Place::More(more) => format!("+{more}"),
            })
            .collect()
    }

    #[test]
    fn up_to_three_faces_in_member_order_then_two_and_more() {
        let bots = Bots::default();
        let chat = |n: usize| (0..n).map(|ix| member(&format!("bot_{}", (b'e' - ix as u8) as char), Some(sky()))).collect::<Vec<_>>();
        assert_eq!(ids(&places(&chat(1), &bots)), ["bot_e"]);
        assert_eq!(ids(&places(&chat(3), &bots)), ["bot_e", "bot_d", "bot_c"]);
        assert_eq!(ids(&places(&chat(4), &bots)), ["bot_e", "bot_d", "+2"]);
        assert_eq!(ids(&places(&chat(5), &bots)), ["bot_e", "bot_d", "+3"]);
    }

    #[test]
    fn a_member_whose_look_is_unknown_gets_the_neutral_face() {
        let places = places(&[member("bot_gone", None)], &Bots::default());
        assert_eq!(places, [Place::Face { id: "bot_gone".into(), look: unknown_bot_look() }]);
    }

    #[test]
    fn a_member_the_chat_gives_no_look_is_drawn_as_the_bots_list_has_it() {
        let there: kuvo_box::bots::Elsewhere = serde_json::from_value(serde_json::json!({ "id": "bot_far", "look": { "color": "sky", "shape": "round", "face": "calm" } })).unwrap();
        let bots = Bots { elsewhere: vec![there], ..Bots::default() };
        assert_eq!(places(&[member("bot_far", None)], &bots), [Place::Face { id: "bot_far".into(), look: sky() }]);
    }
}
