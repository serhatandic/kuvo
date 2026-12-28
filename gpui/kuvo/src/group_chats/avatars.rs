//! A group chat's members' faces, bots and sessions' logos alike, its leader first and large, the
//! others small, tucked in behind its edge. In a list ([`crew`]) they take the room a bot's face
//! has, so a chat's name starts where a bot's does, and up to four stand there; the title bar has
//! the same in a row ([`faces`]). With more than four, the last place says how many aren't shown.
//! Each lies over the one after it. Faces are drawn at rest, never animated.
//!
//! The sizes and places are the user's own pick, small ones partly covered: they aren't to be
//! spread out or resized.

use gpui::{AnyElement, App, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, Styled, canvas, div, px};
use kuvo_box::areas::Look;
use kuvo_box::group_chats::{GroupChatSummary, Member};
use kuvo_ui::bot::{Manner, Motion, State, paint_bot, seed_of};
use crate::bot_face::wears;
use kuvo_ui::{
    ActiveTheme, AvatarFrame, Icon, IconName, IconSize, icon::Mark, sight,
    theme::{MEDIUM, space},
};

use crate::areas::{Bots, unknown_bot_look};

/// How many places there are, the last for "+N" where there are more members.
const PLACES: usize = 4;
/// How many there are where the title needs the room.
const FEWER: usize = 2;
/// The title bar's leader, and everyone after it.
const FACE: f32 = 20.;
const SMALL_FACE: f32 = 16.;
/// How much of a small face in the title bar the one before it covers.
const COVERED: f32 = 0.28;
/// The room a list gives a chat's faces, in the units of [`seats`].
const ROOM: f32 = 40.;

/// One place in a chat's faces.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Face { id: String, look: Look },
    /// How many members more than the faces shown.
    More(usize),
    Session { id: String, provider: Option<String> },
}

/// The members of a chat, for its row.
pub fn members_of(chat: &GroupChatSummary, bots: &Bots) -> Vec<Place> {
    stack(everyone(chat, bots), PLACES)
}

/// The members of a chat, for the title bar: as many as it shows, then the fewer it shows where
/// there's less room (nothing, where that would be as many).
pub fn participants(chat: &GroupChatSummary, bots: &Bots) -> Vec<Vec<Place>> {
    let everyone = everyone(chat, bots);
    let fewer = (everyone.len() > FEWER).then(|| stack(everyone.clone(), FEWER));
    std::iter::once(stack(everyone, PLACES)).chain(fewer).collect()
}

/// Everyone in a chat, its leader first.
fn everyone(chat: &GroupChatSummary, bots: &Bots) -> Vec<Place> {
    let session = |id: &str| Place::Session {
        id: id.to_owned(),
        provider: chat.session_providers.as_ref().and_then(|providers| providers.get(id)).cloned(),
    };
    let leader = if chat.leader.starts_with("ses_") { session(&chat.leader) } else { bot(&chat.leader, bots) };
    let others = chat.other_members.iter().flatten().map(|member| match member {
        Member::Bot(m) => bot(&m.bot, bots),
        Member::Session(m) => session(&m.session),
    });
    std::iter::once(leader).chain(others).collect()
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

fn bot(id: &str, bots: &Bots) -> Place {
    let look = bots.bots.iter().find(|bot| bot.id == id).map(|bot| bot.look.clone())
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

/// What's behind a row of faces: the gap around one that lies over the next shows it, at rest and
/// while the pointer is over `group`.
#[derive(Clone)]
pub struct Behind {
    pub rest: Hsla,
    pub hovered: Hsla,
    pub group: SharedString,
}

/// Where a face stands in a list's [`ROOM`]: its left, its top and its size.
type Seat = (f32, f32, f32);

/// Where `count` faces stand, the leader first; with `more`, the last is "+N".
fn seats(count: usize, more: bool) -> &'static [Seat] {
    match (count, more) {
        (0 | 1, _) => &[(6., 6., 28.)],
        (2, _) => &[(0., 0., 30.), (21., 21., 19.)],
        (3, _) => &[(0., 0., 29.), (23., 15., 17.), (9., 23., 17.)],
        (_, false) => &[(0., 0., 28.), (24., 7., 16.), (21.5, 21.5, 16.), (7., 24., 16.)],
        (_, true) => &[(0., 0., 28.), (24., 7., 16.), (21.5, 21.5, 16.), (5., 26.5, 14.)],
    }
}

/// A chat's members in the `size` a bot's face has there: the leader large, up to three others
/// small behind its edge.
pub fn crew(group: &str, places: Vec<Place>, size: Pixels, behind: &Behind, cx: &App) -> AnyElement {
    let slot = {
        let group = group.to_owned();
        div().debug_selector(move || format!("group-{group}-faces")).relative().flex_none().size(size)
    };
    let Some(last) = places.len().checked_sub(1) else {
        return slot.flex().items_center().justify_center().child(Icon::new(IconName::Message).size(IconSize::XLarge).color(cx.theme().colors.icon)).into_any_element();
    };
    let seats = seats(places.len(), matches!(places[last], Place::More(_)));
    let unit = size / ROOM;
    // Drawn last to first, so each lies over the one after it.
    let children = places.into_iter().zip(seats).enumerate().rev().map(|(ix, (place, &(left, top, face)))| {
        let at = div().absolute().left(unit * left).top(unit * top).size(unit * face);
        place_face(group, place, unit * face, words_for(unit * face), at, (ix < last).then_some(behind), cx)
    });
    slot.children(children).into_any_element()
}

/// The gap around a face of `face` that lies over another.
fn gap(face: Pixels) -> f32 {
    (f32::from(face) * 0.08).clamp(1.25, 2.)
}

/// What a session's face is drawn from: its agent's logo and what tells it apart, or a
/// speech bubble where Kuvo has none, or one that can't be read this small.
fn logo(provider: Option<&str>, cx: &App) -> (&'static str, Hsla, &'static str) {
    let c = &cx.theme().colors;
    match provider.and_then(crate::work_bars::session_mark).filter(|(_, path, _)| sight::reads(path, cx)) {
        Some((service, path, color)) => (path, color.unwrap_or(c.text), service),
        None => (IconName::Message.path(), c.icon, "bubble"),
    }
}

/// The size of "+N" where faces are `face` large.
fn words_for(face: Pixels) -> Pixels {
    (face * 0.52).clamp(px(8.), px(11.))
}

/// One member's face at its place, with a gap around it where it lies `over` another; "+N" in `words`.
fn place_face(group: &str, place: Place, face: Pixels, words: Pixels, at: Div, over: Option<&Behind>, cx: &App) -> AnyElement {
    let group = group.to_owned();
    match place {
        Place::Session { id, provider } => {
            let (path, color, service) = logo(provider.as_deref(), cx);
            let around = over.cloned().map(|behind| {
                let around = |color| div().absolute().inset_0().children(sight::outline(path, gap(face), color, cx));
                div().absolute().inset_0().child(around(behind.rest))
                    .child(around(behind.hovered).invisible().group_hover(behind.group, |over| over.visible()))
            });
            let mark = format!("group-stack-{id}-{service}");
            at.debug_selector(move || format!("group-{group}-face-{id}"))
                .children(around)
                .child(sight::matched(path, face, color, cx).debug_selector(move || mark))
                .into_any_element()
        }
        Place::Face { id, look } => {
            let pose = Motion::settled_in(seed_of(&id), &look.face, State::Idle, Manner::Calm).pose(f32::from(face));
            let key = format!("stack:{id}");
            let drawn = |around: Option<Hsla>| {
                let (key, look) = (key.clone(), look.clone());
                canvas(|_, _, _| (), move |bounds, _, window, cx| {
                    let tone = cx.theme().colors.art.bot;
                    paint_bot(&key, bounds, wears(&look), &pose, kuvo_ui::bot::Pace::STILL, around.map(|color| (color, gap(face))), &tone, window, cx)
                })
                .size_full()
            };
            at.debug_selector(move || format!("group-{group}-face-{id}"))
                .child(drawn(over.map(|behind| behind.rest)))
                .children(over.map(|behind| {
                    div().absolute().inset_0().invisible().group_hover(behind.group.clone(), |over| over.visible()).child(drawn(Some(behind.hovered)))
                }))
                .into_any_element()
        }
        Place::More(more) => at
            .debug_selector(move || format!("group-{group}-more-{more}"))
            .flex()
            .items_center()
            .justify_center()
            .text_size(words)
            .line_height(words)
            .font_weight(MEDIUM)
            .text_color(cx.theme().colors.text_muted)
            .child(format!("+{}", more.min(99)))
            .into_any_element(),
    }
}

/// The title bar's row of them.
pub fn faces(group: &str, places: Vec<Place>, behind: &Behind, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = group.to_owned();
    let slot = div().debug_selector(move || format!("group-{id}-faces")).relative().flex_none().h(px(FACE));
    let Some(last) = places.len().checked_sub(1) else {
        return slot.w(px(FACE)).flex().items_center().child(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)).into_any_element();
    };
    let mut end = 0.;
    let stands: Vec<_> = places.into_iter().enumerate().map(|(ix, place)| {
        let (face, covered) = match (ix, &place) {
            (0, _) => (FACE, 0.),
            // (Under its edge only a little, so the "+" shows.)
            (_, Place::More(_)) => (SMALL_FACE, 1.),
            _ => (SMALL_FACE, SMALL_FACE * COVERED),
        };
        let left = end - covered;
        end = left + face;
        (place, left, face)
    }).collect();
    // Drawn last to first, so each lies over the one after it.
    let children: Vec<AnyElement> = stands.into_iter().enumerate().rev().map(|(ix, (place, left, face))| {
        // (The small ones stand a little lower, as in a list.)
        let at = div().absolute().top(px((FACE - face) * 0.75)).left(px(left)).size(px(face));
        place_face(group, place, px(face), words_for(px(FACE)), at, (ix < last).then_some(behind), cx)
    }).collect();
    slot.w(px(end)).children(children).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(id: &str, look: Option<Look>) -> kuvo_box::bots::Elsewhere {
        serde_json::from_value(serde_json::json!({ "id": id, "look": look.map(|l| serde_json::json!({ "color": l.color, "shape": l.shape, "face": l.face })) })).unwrap()
    }

    fn sky() -> Look {
        Look { color: "sky".into(), shape: "round".into(), face: "calm".into(), material: None }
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
    fn up_to_four_faces_in_member_order_then_three_and_more() {
        let bots = Bots::default();
        let chat = |n: usize| stack((0..n).map(|ix| bot(&format!("bot_{}", (b'e' - ix as u8) as char), &bots)).collect(), PLACES);
        assert_eq!(ids(&chat(1)), ["bot_e"]);
        assert_eq!(ids(&chat(3)), ["bot_e", "bot_d", "bot_c"]);
        assert_eq!(ids(&chat(4)), ["bot_e", "bot_d", "bot_c", "bot_b"]);
        assert_eq!(ids(&chat(5)), ["bot_e", "bot_d", "bot_c", "+2"]);
    }

    /// The arrangement the user picked, number for number: the leader large, the others behind it.
    #[test]
    fn the_leader_is_large_and_the_others_are_tucked_in_behind_it() {
        assert_eq!(seats(1, false), [(6., 6., 28.)]);
        assert_eq!(seats(2, false), [(0., 0., 30.), (21., 21., 19.)]);
        assert_eq!(seats(3, false), [(0., 0., 29.), (23., 15., 17.), (9., 23., 17.)]);
        assert_eq!(seats(4, false), [(0., 0., 28.), (24., 7., 16.), (21.5, 21.5, 16.), (7., 24., 16.)]);
        assert_eq!(seats(4, true), [(0., 0., 28.), (24., 7., 16.), (21.5, 21.5, 16.), (5., 26.5, 14.)]);
    }

    #[test]
    fn a_member_is_drawn_as_the_bots_list_has_it_or_with_the_neutral_face() {
        let bots = Bots { elsewhere: vec![there("bot_far", Some(sky()))], ..Bots::default() };
        assert_eq!(bot("bot_far", &bots), Place::Face { id: "bot_far".into(), look: sky() });
        assert_eq!(bot("bot_gone", &bots), Place::Face { id: "bot_gone".into(), look: unknown_bot_look() });
    }
}
