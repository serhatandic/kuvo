//! Static multi-bot avatars for group chat rows in the Bots sidebar.
//!
//! Every bot keeps its real silhouette, colour and resting face (`Look`), painted as a settled
//! idle pose with no frame scheduling or motion timers.

use gpui::{AnyElement, App, Hsla, IntoElement, ParentElement, Pixels, Styled, canvas, div, px};
use kuvo_box::areas::Look;
use kuvo_box::groups::GroupMember;
use kuvo_ui::bot::{Motion, Shape, State, paint_profile_bot_cutout, seed_of};
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, theme::{MEDIUM, radius}};

use crate::areas::unknown_bot_look;

/// Layout variants for a group chat row's leading avatar cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAvatarStyle {
    /// Option A: 2–3 overlapping avatars in a horizontal row, with "+N" beyond that.
    Stack,
    /// Option B: a 2×2 rounded tile of small avatars (with "+N" in the fourth cell when > 4).
    Grid,
    /// Option C: first avatar larger with companion avatar(s) tucked at its corner.
    Corner,
}

/// Paints one settled, non-animated bot face filling `size` square, with an optional silhouette
/// cutout halo in `cutout` so overlapping bots separate cleanly.
fn static_bot(id: &str, look: Option<&Look>, size: Pixels, cutout: Option<(Hsla, f32)>) -> AnyElement {
    let look = look.cloned().unwrap_or_else(unknown_bot_look);
    let pose = Motion::settled_in(seed_of(id), &look.face, State::Idle).pose(f32::from(size));
    let shape = Shape::of(&look.shape);
    let color = look.color;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            paint_profile_bot_cutout(bounds, shape, &color, &pose, cutout, cx.theme().appearance.is_dark(), window);
        },
    )
    .size(size)
    .flex_none()
    .into_any_element()
}

/// Draws a group chat's member avatars in `style`, using `cutout` as the row's background color
/// for silhouette separation. Never animated.
#[allow(dead_code)]
pub fn group_avatars(members: &[GroupMember], style: GroupAvatarStyle, cutout: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    if members.is_empty() {
        return div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(32.))
            .child(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon))
            .into_any_element();
    }
    match style {
        GroupAvatarStyle::Stack => render_stack(members, cutout, cx),
        GroupAvatarStyle::Grid => render_grid(members, cx),
        GroupAvatarStyle::Corner => render_corner(members, cutout, cx),
    }
}

/// Computes `(shown_count, overflow_count)` for the horizontal stack layout.
fn stack_counts(total: usize) -> (usize, usize) {
    const MAX_SHOWN: usize = 3;
    (total.min(MAX_SHOWN), total.saturating_sub(MAX_SHOWN))
}

/// Option A: 2–3 overlapping bots in a horizontal row, left-most on top, with a quiet "+N" pill
/// when there are more than 3 bots.
fn render_stack(members: &[GroupMember], cutout: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    const FACE: f32 = 20.;
    const STEP: f32 = 13.;
    const HALO: f32 = 1.6;

    let (shown, extra) = stack_counts(members.len());
    let faces_width = FACE + (shown.saturating_sub(1) as f32) * STEP;
    let badge_width = if extra > 0 { 22. } else { 0. };
    let total_width = if extra > 0 { faces_width + badge_width - 3. } else { faces_width };

    let mut container = div().relative().flex_none().w(px(total_width)).h(px(FACE));

    // Paint back-to-front so the left-most bot sits on top and visually descends left to right.
    if extra > 0 {
        let badge_x = faces_width - 3.;
        container = container.child(
            div()
                .absolute()
                .left(px(badge_x))
                .top(px(0.))
                .h(px(FACE))
                .min_w(px(badge_width))
                .px(px(4.))
                .rounded(radius::PILL)
                .bg(c.sunken)
                .border_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .line_height(px(12.))
                .font_weight(MEDIUM)
                .text_color(c.text_muted)
                .child(format!("+{extra}")),
        );
    }

    for ix in (0..shown).rev() {
        let member = &members[ix];
        let x = ix as f32 * STEP;
        // Every bot behind the right-most or in front of another gets a silhouette cutout matching
        // the row background so adjacent shapes read cleanly.
        let halo = (ix + 1 < shown || extra > 0).then_some((cutout, HALO));
        container = container.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(0.))
                .child(static_bot(&member.id, member.look.as_ref(), px(FACE), halo)),
        );
    }

    container.into_any_element()
}

/// Option B: a 36×36 rounded tile holding a 2×2 arrangement of small static avatars (with "+N" in
/// the fourth cell when a group has more than 4 bots).
fn render_grid(members: &[GroupMember], cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    const TILE: f32 = 36.;
    const INNER: f32 = 34.; // inside 1px border

    let mut tile = div()
        .relative()
        .flex_none()
        .size(px(TILE))
        .rounded(radius::NAV)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border);

    match members.len() {
        1 => {
            const FACE: f32 = 22.;
            let offset = (INNER - FACE) / 2.;
            tile = tile.child(
                div()
                    .absolute()
                    .left(px(offset))
                    .top(px(offset))
                    .child(static_bot(&members[0].id, members[0].look.as_ref(), px(FACE), None)),
            );
        }
        2 => {
            // Diagonal pair fills the tile generously and stays super legible.
            const FACE: f32 = 16.;
            let coords = [(2.5, 2.5), (INNER - FACE - 2.5, INNER - FACE - 2.5)];
            for (member, (x, y)) in members.iter().zip(coords) {
                tile = tile.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .child(static_bot(&member.id, member.look.as_ref(), px(FACE), None)),
                );
            }
        }
        3 => {
            // Balanced triangle: two across the top, one centered below.
            const FACE: f32 = 14.;
            let pad = 2.5;
            let right = INNER - FACE - pad;
            let mid_x = (INNER - FACE) / 2.;
            let bottom = INNER - FACE - pad;
            let coords = [(pad, pad), (right, pad), (mid_x, bottom)];
            for (member, (x, y)) in members.iter().zip(coords) {
                tile = tile.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .child(static_bot(&member.id, member.look.as_ref(), px(FACE), None)),
                );
            }
        }
        4 => {
            const FACE: f32 = 14.;
            let pad = 2.5;
            let right = INNER - FACE - pad;
            let bottom = INNER - FACE - pad;
            let coords = [(pad, pad), (right, pad), (pad, bottom), (right, bottom)];
            for (member, (x, y)) in members.iter().zip(coords) {
                tile = tile.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .child(static_bot(&member.id, member.look.as_ref(), px(FACE), None)),
                );
            }
        }
        n => {
            // Three bots in the first three cells, "+N" counter in the fourth.
            const FACE: f32 = 14.;
            let pad = 2.5;
            let right = INNER - FACE - pad;
            let bottom = INNER - FACE - pad;
            let coords = [(pad, pad), (right, pad), (pad, bottom)];
            for (member, (x, y)) in members.iter().take(3).zip(coords) {
                tile = tile.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .child(static_bot(&member.id, member.look.as_ref(), px(FACE), None)),
                );
            }
            let extra = n - 3;
            tile = tile.child(
                div()
                    .absolute()
                    .left(px(right))
                    .top(px(bottom))
                    .size(px(FACE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.5))
                    .line_height(px(11.))
                    .font_weight(MEDIUM)
                    .text_color(c.text_muted)
                    .child(format!("+{extra}")),
            );
        }
    }

    tile.into_any_element()
}

/// Option C: frameless organic cluster anchored by a larger primary bot with companion(s) tucked
/// at its corner, separated by shape-accurate cutouts.
fn render_corner(members: &[GroupMember], cutout: Hsla, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    const BOX: f32 = 36.;
    const HALO: f32 = 1.6;

    let mut cluster = div().relative().flex_none().size(px(BOX));

    match members.len() {
        1 => {
            cluster = cluster.child(
                div()
                    .absolute()
                    .left(px(4.))
                    .top(px(4.))
                    .child(static_bot(&members[0].id, members[0].look.as_ref(), px(28.), None)),
            );
        }
        2 => {
            // Primary bot large at top-left, second bot tucked cleanly at its bottom-right corner.
            cluster = cluster
                .child(
                    div()
                        .absolute()
                        .left(px(1.))
                        .top(px(1.))
                        .child(static_bot(&members[0].id, members[0].look.as_ref(), px(25.), None)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(18.))
                        .top(px(18.))
                        .child(static_bot(&members[1].id, members[1].look.as_ref(), px(17.), Some((cutout, HALO)))),
                );
        }
        3 => {
            // Primary bot large at top-left, third bot peeking at upper-right, second bot tucked
            // in the foreground at bottom-right.
            cluster = cluster
                .child(
                    div()
                        .absolute()
                        .left(px(20.))
                        .top(px(1.))
                        .child(static_bot(&members[2].id, members[2].look.as_ref(), px(14.), None)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(1.))
                        .top(px(2.))
                        .child(static_bot(&members[0].id, members[0].look.as_ref(), px(23.), Some((cutout, HALO)))),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(18.))
                        .top(px(18.))
                        .child(static_bot(&members[1].id, members[1].look.as_ref(), px(16.), Some((cutout, HALO)))),
                );
        }
        n => {
            // Primary bot large at top-left, second bot tucked at upper-right, and a quiet "+N"
            // pill tucked at the bottom-right corner so the silhouette stays crisp and uncluttered.
            let extra = n - 2;
            cluster = cluster
                .child(
                    div()
                        .absolute()
                        .left(px(19.))
                        .top(px(1.))
                        .child(static_bot(&members[1].id, members[1].look.as_ref(), px(16.), None)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(1.))
                        .top(px(2.))
                        .child(static_bot(&members[0].id, members[0].look.as_ref(), px(23.), Some((cutout, HALO)))),
                )
                .child(
                    div()
                        .absolute()
                        .right(px(0.))
                        .bottom(px(0.))
                        .p(px(1.5))
                        .rounded(radius::PILL)
                        .bg(cutout)
                        .child(
                            div()
                                .rounded(radius::PILL)
                                .border_1()
                                .border_color(c.border)
                                .bg(c.sunken)
                                .h(px(15.))
                                .min_w(px(19.))
                                .px(px(3.5))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.5))
                                .line_height(px(11.))
                                .font_weight(MEDIUM)
                                .text_color(c.text_muted)
                                .child(format!("+{extra}")),
                        ),
                );
        }
    }

    cluster.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::stack_counts;

    #[test]
    fn stack_shows_up_to_three_bots_and_counts_overflow() {
        assert_eq!(stack_counts(1), (1, 0));
        assert_eq!(stack_counts(2), (2, 0));
        assert_eq!(stack_counts(3), (3, 0));
        assert_eq!(stack_counts(5), (3, 2));
    }
}
