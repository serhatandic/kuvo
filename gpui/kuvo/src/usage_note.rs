//! The first-launch note about anonymous usage (#222): a small card at the window's bottom right,
//! once for your setup, saying in a line what's shared, with a link to the privacy page for the
//! rest; nothing is sent before it. It isn't in the way: the window works as ever behind it.
//!
//! Whether it's due, and its words, are the box's (`kuvo/analytics`'s `noteDue`, `note` and
//! `list`); the app asks this computer's own box, draws them, and tells the box how it ended:
//! Turn Off (`PUT kuvo/analytics` with `enabled: false` and `noted`), quiet beside the primary
//! Keep On; or Keep On, its close, or its time
//! (`note.closesAfterMs`, counted only while the window is in front and the pointer isn't over the
//! card) with `noted` alone: sharing stays on. Learn more opens the page and changes nothing. Not
//! ended before the app quits, it's due again next launch. Never over the first run or What's New.
//! A development build of the app shows no note and sends no events of its own (tests and shots
//! draw it against the stand-in).

use std::time::Instant;

use kuvo_ui::Raised as _;
use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, deferred, div, px};
use kuvo_box::settings::UsageNote;
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, IconName, StyledType, TypeSize, theme::{space}};
use gpui::prelude::FluentBuilder as _;

/// How it ends: Turn Off, or its close (or its time), sharing left on.
pub struct Ends<T, C, H> {
    pub turn_off: T,
    pub close: C,
    /// The pointer came over it or left it (its time waits meanwhile).
    pub hover: H,
}

/// The card at the window's bottom right, over what's there but in nothing's way: its title and
/// close, its line, then Learn more (to `list`, where the box gives it), a quiet Turn Off and the
/// filled Keep On.
pub fn card<T, C, H>(words: &UsageNote, list: Option<String>, hovered: bool, ends: Ends<T, C, H>, cx: &App) -> AnyElement
where
    T: Fn(&mut Window, &mut App) + 'static,
    C: Fn(&mut Window, &mut App) + 'static,
    H: Fn(bool, &mut Window, &mut App) + 'static,
{
    let c = cx.theme().colors.clone();
    let Ends { turn_off, close, hover } = ends;
    // (Keep On and the close end it the same way: shown, sharing left on.)
    let close = std::rc::Rc::new(close);
    let keep_close = close.clone();
    let keep_on = words.keep_on.clone().map(|label| {
        Button::new("usage-note-keep-on", label).primary().size(ButtonSize::Small).on_click(move |_, window, cx| keep_close(window, cx))
    });
    // Turn Off: always there, quiet beside Keep On.
    let off = div()
        .id("usage-note-turn-off")
        .debug_selector(|| "usage-note-turn-off".into())
        .tab_index(0)
        .cursor_pointer()
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .hover(|s| s.text_color(c.text).underline())
        .focus_visible(|s| s.underline())
        .child(words.turn_off.clone())
        .on_click(move |_, window, cx| turn_off(window, cx));
    let more = list.map(|list| {
        div()
            .id("usage-note-more")
            .debug_selector(|| "usage-note-more".into())
            .tab_index(0)
            .cursor_pointer()
            .text_ui(TypeSize::Small)
            .text_color(c.accent_text)
            .hover(|s| s.underline())
            .focus_visible(|s| s.underline())
            .child(words.more.clone())
            // (As given: a privacy link carries no mark of where it was opened. It leaves the card
            // where it is, and its time going.)
            .on_click(move |_, _, cx| cx.open_url(&list))
    });
    let card = div()
        .id("usage-note")
        .debug_selector(|| "usage-note".into())
        .occlude()
        .on_hover(move |hovered, window, cx| hover(*hovered, window, cx))
        .w(px(320.))
        .flex()
        .flex_col()
        .gap(space::S1_5)
        .pl(space::S4)
        .pr(space::S2)
        .pt(space::S2)
        .pb(space::S3)
        .popover_surface(cx)
        .when(hovered, |d| d.border_color(c.border_strong))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S2)
                .child(div().pt(space::S1).text_ui(TypeSize::Body).medium().text_color(c.text).child(words.title.clone()))
                .child(Button::icon_only("usage-note-close", IconName::Close, "Close").size(ButtonSize::Small).on_click(move |_, window, cx| close(window, cx))),
        )
        .child(div().pr(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(words.words.clone()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(space::S1)
                // (The card's right edge is the close's; the row keeps the left's margin.)
                .pr(space::S2)
                .child(div().children(more))
                .child(div().flex().items_center().gap(space::S3).child(off).children(keep_on)),
        )
        .animate_in(Direction::FromBottom, true);
    // (Drawn over the window as its sheets are, before them: a sheet opened later, a popover, or
    // the Quit note covers it.)
    deferred(div().absolute().bottom(space::S4).right(space::S4).child(card)).into_any_element()
}

/// One clock for the process, including the time spent in Launch before Home opens.
struct Startup {
    launched: Instant,
    window_ms: Option<u64>,
}

impl gpui::Global for Startup {}

pub fn launched(launched: Instant, cx: &mut App) {
    cx.set_global(Startup { launched, window_ms: None });
}

/// The area that opened first, in the published list's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenedArea {
    Sessions,
    Home,
    Settings,
    Library,
    Marketplace,
    Other,
}

impl OpenedArea {
    pub fn word(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Home => "home",
            Self::Settings => "settings",
            Self::Library => "library",
            Self::Marketplace => "marketplace",
            Self::Other => "other",
        }
    }
}

/// The area shown by the first usable workspace frame: the Sessions landing view is `home`,
/// an open conversation is `sessions`, and the other rail areas are named where the list has
/// words for them.
pub(crate) fn opened_area(area: crate::area::Area, landing: bool, library: bool, marketplace: bool) -> OpenedArea {
    use crate::area::Area;
    match area {
        Area::Settings => OpenedArea::Settings,
        Area::Library if library => OpenedArea::Library,
        Area::Marketplace if marketplace => OpenedArea::Marketplace,
        Area::Sessions if landing => OpenedArea::Home,
        Area::Sessions => OpenedArea::Sessions,
        _ => OpenedArea::Other,
    }
}

/// Called only for the usable workspace, after the starting and first-run screens.
/// Take the times after the frame has drawn. When Sessions is shown at startup, wait for its
/// list; otherwise the launch is recorded on this frame with the window time alone.
pub(crate) fn workspace_frame(sessions_visible: bool, list_drawn: bool, area: OpenedArea, cx: &mut App) {
    let Some(start) = cx.try_global::<Startup>() else { return };
    if sessions_visible && start.window_ms.is_some() && !list_drawn {
        return;
    }
    cx.defer(move |cx| {
        if !cx.has_global::<Startup>() {
            return;
        }
        let now = cx.background_executor().now();
        let start = cx.global_mut::<Startup>();
        let elapsed = now.saturating_duration_since(start.launched).as_millis() as u64;
        let window_ms = *start.window_ms.get_or_insert(elapsed);
        if sessions_visible && list_drawn {
            cx.remove_global::<Startup>();
            tell("app_started", serde_json::json!({ "window_ms": window_ms, "first_list_ms": elapsed, "opened_area": area.word() }), cx);
        } else if !sessions_visible {
            cx.remove_global::<Startup>();
            tell("app_started", serde_json::json!({ "window_ms": window_ms, "opened_area": area.word() }), cx);
        }
    });
}

/// This computer's own box, which the app's own events go through (set by the window: none with
/// no box here, and then none are sent).
pub struct Through(pub Option<kuvo_box::BoxClient>);

impl gpui::Global for Through {}

/// One of the app's events on the published list, sent
/// through this computer's box, which keeps it only once the note was shown and sharing is on.
/// Nothing else of the app's goes: the box refuses anything not on the list.
pub fn tell(name: &'static str, properties: serde_json::Value, cx: &mut App) {
    let Some(client) = cx.try_global::<Through>().and_then(|through| through.0.clone()) else { return };
    let events = serde_json::json!([{ "name": name, "properties": properties }]);
    cx.background_executor().spawn(async move {
        let _ = client.app_events(events);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::area::Area;

    #[test]
    fn opened_areas_use_their_published_words() {
        assert_eq!(opened_area(Area::Sessions, true, false, false).word(), "home");
        assert_eq!(opened_area(Area::Sessions, false, false, false).word(), "sessions");
        assert_eq!(opened_area(Area::Settings, false, false, false).word(), "settings");
        assert_eq!(opened_area(Area::Library, false, true, false).word(), "library");
        assert_eq!(opened_area(Area::Marketplace, false, false, true).word(), "marketplace");
        assert_eq!(opened_area(Area::Bots, false, false, false).word(), "other");
        assert_eq!(opened_area(Area::Queue, false, false, false).word(), "other");
        assert_eq!(opened_area(Area::Insights, false, false, false).word(), "other");
    }
}
