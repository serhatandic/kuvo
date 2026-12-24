//! A group chat's members' faces. Its row in the Bots sidebar starts with its first two, one over
//! the other in the room a bot's face has ([`pair`]), so its name starts where a bot's does: its
//! bots only. The title bar has up to three members, sessions too, left to right in the chat's own
//! order, and "+N" in the third place when there are more ([`faces`]), or its leader and "+N" where
//! its title needs the room: bots overlap (the left-most on top), a session's logo stands beside them. Faces are drawn at rest, never animated.

use gpui::{AnyElement, App, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, canvas, div, px};
use kuvo_box::areas::Look;
use kuvo_box::group_chats::{GroupChatSummary, Member};
use kuvo_box::groups::GroupMember;
use kuvo_ui::bot::paint::paint_profile_bot_cutout;
use kuvo_ui::bot::{Manner, Motion, Shape, State, seed_of};
use kuvo_ui::{
    ActiveTheme, AvatarFrame, Icon, IconName, IconSize, icon::Mark,
    theme::{MEDIUM, radius, space},
};

use crate::areas::{Bots, unknown_bot_look};

const FACE: f32 = 20.;
/// How far each next face starts from the one before it.
const STEP: f32 = 12.;
const PLACES: usize = 3;
/// How many there are where the title needs the room.
const FEWER: usize = 2;
/// How much of a bot's face each of a [`pair`] takes.
const PAIR_FACE: f32 = 27. / 40.;
/// Where "+N" starts from the face before it: under its edge only a little, so the "+" shows.
const MORE_STEP: f32 = FACE - 3.;
/// Where what's beside a logo starts, or a logo beside what's before it: a logo cut by another face
/// couldn't be told.
const BESIDE: f32 = FACE + 3.;
/// The row's colour drawn around a face that overlaps the next, so the two read apart.
const HALO: Pixels = space::S0_5;

/// One place in a chat's faces.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Face { id: String, look: Look },
    /// How many members more than the faces shown.
    More(usize),
    Session { id: String, provider: Option<String> },
}

/// A chat's places, in its member order: every member's face up to three; past that, two faces
/// and "+N" for the rest.
pub fn places(members: &[GroupMember], bots: &Bots) -> Vec<Place> {
    stack(members.iter().map(|member| bot(&member.id, member.look.as_ref(), bots)).collect(), PLACES)
}

/// The bots of a chat, for its row: its leader first.
pub fn bots_of(chat: &GroupChatSummary, bots: &Bots) -> Vec<Place> {
    let others = chat.other_members.iter().flatten().filter_map(|member| match member {
        Member::Bot(m) => Some(m.bot.as_str()),
        Member::Session(_) => None,
    });
    stack(std::iter::once(chat.leader.as_str()).chain(others).map(|id| bot(id, None, bots)).collect(), PLACES)
}

/// Everyone in a chat, its sessions too, for the title bar: as many as it shows, then the fewer it
/// shows where there's less room (nothing, where that would be as many).
pub fn participants(chat: &GroupChatSummary, bots: &Bots) -> Vec<Vec<Place>> {
    let leader = bot(&chat.leader, None, bots);
    let others = chat.other_members.iter().flatten().map(|member| match member {
        Member::Bot(m) => bot(&m.bot, None, bots),
        Member::Session(m) => Place::Session {
            id: m.session.clone(),
            provider: chat.session_providers.as_ref().and_then(|providers| providers.get(&m.session)).cloned(),
        },
    });
    let everyone: Vec<_> = std::iter::once(leader).chain(others).collect();
    let fewer = (everyone.len() > FEWER).then(|| stack(everyone.clone(), FEWER));
    std::iter::once(stack(everyone, PLACES)).chain(fewer).collect()
}

fn stack(mut places: Vec<Place>, most: usize) -> Vec<Place> {
    if places.len() > most {
        let shown = most - 1;
        let more = places.len() - shown;
        places.truncate(shown);
        places.push(Place::More(more));
    }
    places
}

fn bot(id: &str, look: Option<&Look>, bots: &Bots) -> Place {
    let look = look.cloned()
        .or_else(|| bots.bots.iter().find(|bot| bot.id == id).map(|bot| bot.look.clone()))
        .or_else(|| bots.elsewhere.iter().find(|bot| bot.id == id).and_then(|bot| bot.look.clone()))
        .unwrap_or_else(unknown_bot_look);
    Place::Face {id: id.to_owned(), look}
}

/// A session's face, wherever one shows (`slot` tells the places apart for tests): its agent's logo
/// alone, as large as a bot's face of `size`, with nothing behind or around it.
pub(crate) fn session_face(id: &str, provider: Option<&str>, size: Pixels, slot: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let face = AvatarFrame::new(size);
    match provider.and_then(crate::work_bars::session_mark) {
        Some((service, path, color)) => face
            .selector(format!("group-{slot}-{id}-{service}"))
            .child(Mark::new(path).size(size).color(color.unwrap_or(c.text))),
        None => {
            // (Its lines fill less of an icon's square than a logo does of its own.)
            face.child(Icon::new(IconName::Message).size(IconSize::XLarge).color(c.icon))
        }
    }
    .into_any_element()
}

/// Two faces in the `size` a bot's has: the first over the second, down and to the right of it. One
/// on its own sits in the middle.
pub fn pair(group: &str, places: Vec<Place>, size: Pixels, row: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let slot = {
        let group = group.to_owned();
        div().debug_selector(move || format!("group-{group}-faces")).relative().flex_none().size(size)
    };
    let mut places: Vec<Place> = places.into_iter().filter(|place| !matches!(place, Place::More(_))).collect();
    places.truncate(2);
    if places.is_empty() {
        return slot.flex().items_center().justify_center().child(Icon::new(IconName::Message).size(IconSize::XLarge).color(c.icon)).into_any_element();
    }
    // (27 of a row's 40.)
    let face = px((f32::from(size) * PAIR_FACE).round());
    let alone = places.len() == 1;
    // Drawn last to first, so the first lies over the second.
    let children = places.into_iter().enumerate().rev().map(|(ix, place)| {
        let from = if alone { (size - face) / 2. } else { (size - face) * ix as f32 };
        let at = div().absolute().left(from).top(from).size(face);
        let ring = (!alone && ix == 0).then_some(row);
        place_face(group, place, face, at, ring, cx)
    });
    slot.children(children).into_any_element()
}

/// One member's face at its place, `ring`ed where it lies over another.
fn place_face(group: &str, place: Place, face: Pixels, at: Div, ring: Option<Hsla>, cx: &App) -> AnyElement {
    let group = group.to_owned();
    match place {
        Place::Session { id, provider } => {
            let badge = session_face(&id, provider.as_deref(), face, "stack", cx);
            at.debug_selector(move || format!("group-{group}-face-{id}")).child(badge).into_any_element()
        }
        Place::Face { id, look } => {
            let pose = Motion::settled_in(seed_of(&id), &look.face, State::Idle, Manner::Calm).pose(f32::from(face));
            let shape = Shape::of(&look.shape);
            let halo = ring.map(|row| (row, f32::from(HALO)));
            at.debug_selector(move || format!("group-{group}-face-{id}"))
                .child(
                    canvas(|_, _, _| (), move |bounds, _, window, cx| {
                        paint_profile_bot_cutout(bounds, shape, &look.color, &pose, halo, &cx.theme().colors.art.bot, window)
                    })
                    .size_full(),
                )
                .into_any_element()
        }
        // (Drawn by [`faces`], the one with room for it.)
        Place::More(_) => at.into_any_element(),
    }
}

/// Where each of the title bar's `places` starts.
fn starts(places: &[Place]) -> Vec<f32> {
    let mut starts = vec![0.];
    for pair in places.windows(2) {
        let step = match (&pair[0], &pair[1]) {
            (Place::Session { .. }, _) | (_, Place::Session { .. }) => BESIDE,
            (_, Place::More(_)) => MORE_STEP,
            _ => STEP,
        };
        starts.push(starts[starts.len() - 1] + step);
    }
    starts
}

/// The title bar's stack, a face ringed in the surface behind it where it lies over the next.
pub fn faces(group: &str, places: Vec<Place>, row: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = group.to_owned();
    let slot = div().debug_selector(move || format!("group-{id}-faces")).relative().flex_none().h(px(FACE));
    if places.is_empty() {
        return slot.w(px(FACE)).flex().items_center().child(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)).into_any_element();
    }
    let starts = starts(&places);
    let slot = slot.w(px(starts[starts.len() - 1] + FACE));
    // Drawn right to left, so each face lies over the one after it.
    let children = places.into_iter().enumerate().rev().map(|(ix, place)| {
        let at = div().absolute().top_0().left(px(starts[ix])).size(px(FACE));
        let covers = starts.get(ix + 1).is_some_and(|next| next - starts[ix] < FACE);
        let group = group.to_owned();
        match place {
            Place::More(more) => at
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
            place => place_face(&group, place, px(FACE), at, covers.then_some(row), cx),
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
                Place::Face { id, .. } | Place::Session { id, .. } => id.clone(),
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
