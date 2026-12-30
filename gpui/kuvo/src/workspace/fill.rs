//! The side panel filling the window: everything beside the sidebar, until its button is pressed
//! again or a conversation is opened. What it covers isn't drawn, nor counts as seen. It isn't kept:
//! closing the panel, another place or a start of the app each begin with the conversation.

use std::time::Instant;

use super::*;
use kuvo_ui::motion::MotionDuration;

#[derive(Default)]
pub(super) struct PanelFill {
    on: bool,
    slide: Option<Slide>,
    /// What had the keyboard in what's covered now, and what in the panel was given it.
    keyboard: Option<(FocusHandle, FocusHandle)>,
}

/// The panel's edge on its way across: from how wide the panel was, since it was first drawn.
struct Slide {
    from: Pixels,
    since: Option<Instant>,
}

/// How the panel is drawn where it fills the window, or is on its way there or back.
#[derive(Clone, Copy)]
pub(super) struct Filling {
    /// As wide as the panel is now.
    pub(super) width: Pixels,
    /// As wide as what's in it is laid out: once, not at every step.
    pub(super) room: Pixels,
    /// It moves: what it covers, or leaves, is seen beside it.
    pub(super) moves: bool,
}

impl Workspace {
    /// Whether the side panel covers the conversation.
    pub fn is_panel_filled(&self) -> bool {
        self.fill.on && self.panel_shown()
    }

    /// The conversation open and in sight.
    pub(crate) fn in_sight(&self) -> Option<&str> {
        self.opened_here().filter(|_| !self.is_panel_filled())
    }

    /// The panel's button, or its keys: the panel over the window, or back to the width it had.
    pub fn toggle_panel_fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_panel_filled() {
            self.fill_panel(false, cx);
            // (The keyboard goes back where it was, unless it was put elsewhere since.)
            if let Some((before, given)) = self.fill.keyboard.take()
                && given.is_focused(window)
            {
                window.focus(&before, cx);
            }
            return;
        }
        let inside = self.panel_shown() && self.panel.focus_handle(cx).contains_focused(window, cx);
        if !self.panel_open {
            self.toggle_panel(cx);
        }
        self.fill_panel(true, cx);
        if !inside {
            let given = self.panel.read(cx).keyboard(cx);
            self.fill.keyboard = window.focused(cx).map(|before| (before, given.clone()));
            window.focus(&given, cx);
        }
    }

    pub(super) fn fill_panel(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.fill.on == on {
            return;
        }
        let from = self.filling(cx).map_or_else(|| self.panel_rest(), |now| now.width);
        self.fill.on = on;
        self.fill.slide = (self.live && self.panel_shown() && !cx.reduce_motion()).then_some(Slide { from, since: None });
        self.resizing = None;
        if !on {
            self.tell_read(cx);
        }
        cx.notify();
    }

    /// As it is without it, at once: another conversation, or the panel closed.
    pub(super) fn end_fill(&mut self) {
        self.fill = PanelFill::default();
    }

    /// As wide as the panel is beside the conversation, or over it in a narrow window.
    fn panel_rest(&self) -> Pixels {
        // (Its edge's line is beside it.)
        if self.layout.docks { self.panel_width.min(self.layout.widest_panel) + px(1.) } else { self.sheet_width(self.last_wide) }
    }

    /// How the panel is drawn now, where it isn't simply in its place.
    pub(super) fn filling(&self, cx: &App) -> Option<Filling> {
        if !self.panel_shown() {
            return None;
        }
        let room = self.last_wide - self.layout.sidebar.unwrap_or(px(0.));
        let to = if self.fill.on { room } else { self.panel_rest() };
        let Some(slide) = &self.fill.slide else {
            return self.fill.on.then_some(Filling { width: room, room, moves: false });
        };
        let gone = slide.since.map_or(0., |since| cx.background_executor().now().saturating_duration_since(since).as_secs_f32() / MotionDuration::Slow.duration().as_secs_f32());
        let width = slide.from + (to - slide.from) * gpui::ease_out_quint()(gone.min(1.));
        Some(Filling { width, room, moves: true })
    }

    /// The next step of its way, as the window is drawn.
    pub(super) fn step_fill(&mut self, window: &Window, cx: &App) {
        let now = cx.background_executor().now();
        let Some(slide) = &mut self.fill.slide else { return };
        if now.saturating_duration_since(*slide.since.get_or_insert(now)) >= MotionDuration::Slow.duration() {
            self.fill.slide = None;
        } else {
            window.request_animation_frame();
        }
    }

    /// What the covered conversation has to say, for the button that brings it back.
    pub(super) fn said_behind(&self) -> Option<crate::dots::Dot> {
        let session = self.panel_session().filter(|_| self.is_panel_filled())?;
        if self.listing.facts(session).is_some_and(|facts| facts.asked.is_some()) {
            return Some(crate::dots::Dot::NeedsYou);
        }
        self.listing.session_unread(session).then_some(crate::dots::Dot::New)
    }

    /// The panel over what's beside the sidebar, or its edge on the way.
    pub(super) fn filled_panel(&self, filling: Filling, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        // (No id: what's in the panel keeps its place there, like how far it's scrolled.)
        div()
            .debug_selector(|| "panel-filled".into())
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(filling.width)
            .overflow_hidden()
            .occlude()
            .when(filling.moves, |d| d.border_l_1().border_color(c.border))
            .child(self.panel.clone())
            .into_any_element()
    }
}
