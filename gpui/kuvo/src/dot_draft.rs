//! Draft indicator options for comparing quiet unread / needs-you dots across the rail, bot list,
//! sessions sidebar, and limit rings. Only active when a `DotDraft` global is installed by the
//! shots runner; normal app rendering is untouched.

use gpui::{AnyElement, App, Global, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, div, px};
use kuvo_ui::{ActiveTheme, theme::radius};

/// The three draft options for the quiet indicator dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotDraft {
    /// Single 6 px accent dot tucked inside the top-right corner with a surface cutout; same dot
    /// everywhere (no new vs needs-you split). Limit-ring warning dot sits at bottom-left.
    OptionA,
    /// Two-tier 6 px dot with surface cutout: quiet neutral grey (`c.icon`) for "new / unread",
    /// calmer accent (`c.attention`) for "needs you". Limit-ring warning is a 6 px hollow ring pip
    /// at top-right so its silhouette reads as gauge pace rather than unread.
    OptionB,
    /// Ultra-quiet 5 px whisper dot for "new / unread", and a 5 px dot with an 11 px soft halo
    /// for "needs you" (matching the at-work halo). Limit-ring warning is a 6 px hollow ring pip
    /// at bottom-left.
    OptionC,
}

impl Global for DotDraft {}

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

/// Colour of an inline/rail mark for the active draft option.
fn mark_color(draft: DotDraft, kind: DotKind, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match (draft, kind) {
        (DotDraft::OptionA, _) => c.accent,
        (DotDraft::OptionB, DotKind::New) => c.icon,
        (DotDraft::OptionB, DotKind::NeedsYou) => c.attention,
        (DotDraft::OptionC, DotKind::New) => c.attention.opacity(0.72),
        (DotDraft::OptionC, DotKind::NeedsYou) => c.accent,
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

/// A dot tucked inside the top-right corner of a 36×36 rail button tile.
pub fn rail_dot(draft: DotDraft, kind: DotKind, selected: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let color = mark_color(draft, kind, cx);
    // Blend translucent selection over the rail background so the cutout ring matches the tile.
    let cutout = if selected { c.background.blend(c.selected) } else { c.background };
    match (draft, kind) {
        (DotDraft::OptionA | DotDraft::OptionB, _) => div()
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(9.))
            .rounded(radius::PILL)
            .bg(cutout)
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
            .bg(cutout)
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
    }
}

/// Shared inline dot for bot rows, session rows, group chats, and project headers.
pub fn row_dot(draft: DotDraft, kind: DotKind, cx: &App) -> AnyElement {
    let color = mark_color(draft, kind, cx);
    match (draft, kind) {
        (DotDraft::OptionA | DotDraft::OptionB, _) => {
            div().flex_none().size(px(6.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::New) => {
            div().flex_none().size(px(5.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::NeedsYou) => halo(color, px(5.), px(11.)),
    }
}

/// Shared compact-strip gutter dot under a bot's face.
pub fn gutter_dot(draft: DotDraft, kind: DotKind, cx: &App) -> AnyElement {
    let color = mark_color(draft, kind, cx);
    match (draft, kind) {
        (DotDraft::OptionA | DotDraft::OptionB, _) => {
            div().flex_none().size(px(6.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::New) => {
            div().flex_none().size(px(5.)).rounded(radius::PILL).bg(color).into_any_element()
        }
        (DotDraft::OptionC, DotKind::NeedsYou) => halo(color, px(5.), px(10.)),
    }
}

/// Warning / limit-pace pip on a usage ring, seated in the same visual family without reading as
/// top-right unread.
pub fn ring_dot(draft: DotDraft, selector: String, color: Hsla, cx: &App) -> AnyElement {
    let bg = cx.theme().colors.background;
    match draft {
        // Option A: solid 5 px warning/danger pip with cutout, moved to bottom-left so it never
        // competes with top-right unread marks or the bottom-right multi-account count pill.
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
        // Option B: 6 px hollow ring pip at top-right with cutout — same size family, but its
        // hollow centre immediately reads as a limit gauge rather than a solid unread dot.
        DotDraft::OptionB => div()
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
        // Option C: 6 px hollow ring pip at bottom-left — separated by both geometry and corner.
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
