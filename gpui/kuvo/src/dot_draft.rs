//! Draft indicator options for comparing quiet unread / needs-you dots across the rail, bot list,
//! sessions sidebar, and limit rings. Only active when a `DotDraft` global is installed by the
//! shots runner; normal app rendering is untouched.

use gpui::{AnyElement, App, Global, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, div, px};
use kuvo_ui::{ActiveTheme, IconName, theme::radius};

/// The draft options for the quiet indicator dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotDraft {
    /// Round 1 — Single 6 px accent dot tucked inside the top-right corner with a surface cutout;
    /// same dot everywhere (no new vs needs-you split). Limit-ring warning dot sits at bottom-left.
    OptionA,
    /// Round 1 — Two-tier 6 px dot with surface cutout: quiet neutral grey (`c.icon`) for
    /// "new / unread", calmer accent (`c.attention`) for "needs you". Limit-ring warning is a 6 px
    /// hollow ring pip at top-right.
    OptionB,
    /// Round 1 — Ultra-quiet 5 px whisper dot for "new / unread", and a 5 px dot with an 11 px
    /// soft halo for "needs you". Limit-ring warning is a 6 px hollow ring pip at bottom-left.
    OptionC,
    /// Round 2 (Option B refined) — 8 px saturated accent dot tucked inside the 36×36 tile's
    /// top-right (5 px inset, 2 px surface cutout, generous 8 px rail spacing, crisp black/white
    /// filled selected icon). Rail distinguishes blue "needs you" from grey "new"; rows keep
    /// Option B's grey/blue dots and hollow limit-ring pips.
    OptionB2Tucked,
    /// Round 2 (Option B refined) — 8 px saturated accent dot perched on the selected tile's
    /// top-right corner (-1 px overlap) with a 2 px window-background cutout ring biting cleanly
    /// into the tile edge; unselected icons keep the 8 px dot tucked cleanly at the icon corner.
    /// Rail distinguishes blue "needs you" from grey "new"; rows keep Option B.
    OptionB2Corner,
    /// Round 2 (Option B refined) — Same 8 px tucked rail dot as `OptionB2Tucked`, using saturated
    /// blue for both "needs you" and "new" on the rail while keeping Option B's grey "new" and
    /// calm blue "needs you" on sidebar rows.
    OptionB2BlueRail,
}

impl Global for DotDraft {}

/// Draft alternative icon for the Bots rail item (Round 2 comparison shots only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotsIconDraft {
    Alt1,
    Alt2,
    Alt3,
    Alt4,
}

impl Global for BotsIconDraft {}

impl BotsIconDraft {
    pub fn outline(self) -> IconName {
        match self {
            Self::Alt1 => IconName::BotsAlt1,
            Self::Alt2 => IconName::BotsAlt2,
            Self::Alt3 => IconName::BotsAlt3,
            Self::Alt4 => IconName::BotsAlt4,
        }
    }

    pub fn filled(self) -> IconName {
        match self {
            Self::Alt1 => IconName::BotsAlt1Filled,
            Self::Alt2 => IconName::BotsAlt2Filled,
            Self::Alt3 => IconName::BotsAlt3Filled,
            Self::Alt4 => IconName::BotsAlt4Filled,
        }
    }
}

/// Active Bots rail icon override, if any.
pub fn bots_icon(cx: &App) -> Option<BotsIconDraft> {
    cx.try_global::<BotsIconDraft>().copied()
}

/// Whether a mark signals passive new/unread activity or an ask actively waiting on you.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotKind {
    New,
    NeedsYou,
}

/// Active draft option, if any.
pub fn current(cx: &App) -> Option<DotDraft> {
    cx.try_global::<DotDraft>().copied()
}

/// Whether the active draft uses Round 2's refined rail proportions (generous spacing, softer tile
/// corners, high-contrast filled selected icon).
pub fn is_round2(draft: DotDraft) -> bool {
    matches!(draft, DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner | DotDraft::OptionB2BlueRail)
}

/// Colour of a sidebar row / gutter mark for the active draft option.
fn row_color(draft: DotDraft, kind: DotKind, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match (draft, kind) {
        (DotDraft::OptionA, _) => c.accent,
        (
            DotDraft::OptionB | DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner | DotDraft::OptionB2BlueRail,
            DotKind::New,
        ) => c.icon,
        (
            DotDraft::OptionB | DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner | DotDraft::OptionB2BlueRail,
            DotKind::NeedsYou,
        ) => c.attention,
        (DotDraft::OptionC, DotKind::New) => c.attention.opacity(0.72),
        (DotDraft::OptionC, DotKind::NeedsYou) => c.accent,
    }
}

/// Colour of a rail dot for the active draft option. Round 2 uses saturated `c.accent` on the rail
/// so the badge stays jewel-like against both light and dark tiles.
fn rail_color(draft: DotDraft, kind: DotKind, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match (draft, kind) {
        (DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner, DotKind::NeedsYou) => c.accent,
        (DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner, DotKind::New) => c.icon,
        (DotDraft::OptionB2BlueRail, _) => c.accent,
        _ => row_color(draft, kind, cx),
    }
}

/// Soft haloed dot used by Option C for "needs you".
fn halo(color: Hsla, inner: Pixels, outer: Pixels) -> AnyElement {
    div()
        .flex_none()
        .size(outer)
        .rounded(radius::PILL)
        .bg(color.opacity(0.18))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(inner).rounded(radius::PILL).bg(color))
        .into_any_element()
}

/// A dot on a 36×36 rail button tile.
pub fn rail_dot(draft: DotDraft, kind: DotKind, selected: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let color = rail_color(draft, kind, cx);
    // Blend translucent selection over the rail background so a tile-matched cutout matches exactly.
    let tile_bg = if selected { c.background.blend(c.selected) } else { c.background };
    match (draft, kind) {
        (DotDraft::OptionA | DotDraft::OptionB, _) => div()
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(9.))
            .rounded(radius::PILL)
            .bg(tile_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded(radius::PILL).bg(color))
            .into_any_element(),
        (DotDraft::OptionC, DotKind::New) => div()
            .absolute()
            .top(px(5.))
            .right(px(5.))
            .size(px(7.))
            .rounded(radius::PILL)
            .bg(tile_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(5.)).rounded(radius::PILL).bg(color))
            .into_any_element(),
        (DotDraft::OptionC, DotKind::NeedsYou) => div()
            .absolute()
            .top(px(3.))
            .right(px(3.))
            .child(halo(color, px(5.), px(11.)))
            .into_any_element(),
        // Round 2 tucked: 8 px crisp dot inset 5 px from the tile's top-right edge, with a 2 px
        // surface cutout ring separating it cleanly from the icon shoulder.
        (DotDraft::OptionB2Tucked | DotDraft::OptionB2BlueRail, _) => div()
            .absolute()
            .top(px(3.))
            .right(px(3.))
            .size(px(12.))
            .rounded(radius::PILL)
            .bg(tile_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(8.)).rounded(radius::PILL).bg(color))
            .into_any_element(),
        // Round 2 tile-corner overlap: 8 px crisp dot perched on the selected tile's top-right
        // corner (-1 px overlap) with a 2 px window-background cutout ring cutting into the tile;
        // on an unselected icon, tucked cleanly at the icon's top-right shoulder with the same
        // 8 px size and 2 px cutout.
        (DotDraft::OptionB2Corner, _) => {
            let inset = if selected { px(-3.) } else { px(3.) };
            div()
                .absolute()
                .top(inset)
                .right(inset)
                .size(px(12.))
                .rounded(radius::PILL)
                .bg(c.background)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(8.)).rounded(radius::PILL).bg(color))
                .into_any_element()
        }
    }
}

/// Shared inline dot for bot rows, session rows, group chats, and project headers.
pub fn row_dot(draft: DotDraft, kind: DotKind, cx: &App) -> AnyElement {
    let color = row_color(draft, kind, cx);
    match (draft, kind) {
        (DotDraft::OptionC, DotKind::New) => {
            div().flex_none().size(px(5.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::NeedsYou) => halo(color, px(5.), px(11.)),
        _ => div().flex_none().size(px(6.)).rounded(radius::PILL).bg(color).into_any_element(),
    }
}

/// Shared compact-strip gutter dot under a bot's face.
pub fn gutter_dot(draft: DotDraft, kind: DotKind, cx: &App) -> AnyElement {
    let color = row_color(draft, kind, cx);
    match (draft, kind) {
        (DotDraft::OptionC, DotKind::New) => {
            div().flex_none().size(px(5.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::NeedsYou) => halo(color, px(5.), px(10.)),
        _ => div().flex_none().size(px(6.)).rounded(radius::PILL).bg(color).into_any_element(),
    }
}

/// Warning / limit-pace pip on a usage ring, seated in the same visual family without reading as
/// top-right unread.
pub fn ring_dot(draft: DotDraft, selector: String, color: Hsla, cx: &App) -> AnyElement {
    let bg = cx.theme().colors.background;
    match draft {
        // Option A: solid 5 px warning/danger pip with cutout, moved to bottom-left.
        DotDraft::OptionA => div()
            .debug_selector(move || selector)
            .absolute()
            .bottom(px(-1.))
            .left(px(-1.))
            .size(px(8.))
            .rounded(radius::PILL)
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(5.)).rounded(radius::PILL).bg(color))
            .into_any_element(),
        // Option B & Round 2: 6 px hollow ring pip at top-right with cutout — same size family,
        // hollow centre reads as a limit gauge rather than an unread dot.
        DotDraft::OptionB | DotDraft::OptionB2Tucked | DotDraft::OptionB2Corner | DotDraft::OptionB2BlueRail => div()
            .debug_selector(move || selector)
            .absolute()
            .top(px(-1.))
            .right(px(-1.))
            .size(px(9.))
            .rounded(radius::PILL)
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded(radius::PILL).border(px(1.5)).border_color(color).bg(bg))
            .into_any_element(),
        // Option C: 6 px hollow ring pip at bottom-left.
        DotDraft::OptionC => div()
            .debug_selector(move || selector)
            .absolute()
            .bottom(px(-1.))
            .left(px(-1.))
            .size(px(9.))
            .rounded(radius::PILL)
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded(radius::PILL).border(px(1.5)).border_color(color).bg(bg))
            .into_any_element(),
    }
}
