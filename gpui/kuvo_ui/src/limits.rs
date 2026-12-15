//! Draft controls for adjusting a limit independently of a reading.
//! Both positions are on the same scale. The caller supplies the snapped position,
//! drag state and words. No settings or account state live in these pieces.

use crate::{
    ActiveTheme, Icon, IconName, IconSize, Meter, StyledType, TypeSize,
    icon::Mark,
    theme::{radius, scaled, space},
};
use gpui::{
    App, CursorStyle, Div, Hsla, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder as _, relative,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Handle {
    Tick,
    Round,
}

/// A controlled slider face. Attach the gesture to the entire returned strip,
/// including the space above and below the meter. The fill stays put while dragging.
pub struct LimitSlider {
    pub reading: f32,
    pub fill: Hsla,
    pub position: f32,
    pub handle: Handle,
    pub dragging: bool,
    pub ink: Hsla,
}

impl LimitSlider {
    pub fn strip(self, cx: &App) -> Div {
        let c = &cx.theme().colors;
        let (width, height) = match self.handle {
            Handle::Tick => (space::S1_5, space::S4),
            Handle::Round => (space::S3, space::S3),
        };
        let hit = space::S6;
        let thumb = div()
            .absolute()
            .left(relative(self.position.clamp(0., 1.)))
            .top((hit - height) / 2.)
            .ml(-width / 2.)
            .w(width)
            .h(height)
            .rounded(radius::PILL)
            .border_1()
            .border_color(c.elevated)
            .bg(self.ink);
        let thumb = if self.dragging {
            thumb.child(
                div()
                    .absolute()
                    .left(-space::S1)
                    .right(-space::S1)
                    .top(-space::S1)
                    .bottom(-space::S1)
                    .rounded(radius::PILL)
                    .bg(self.ink.opacity(0.16)),
            )
        } else {
            thumb
        };
        div()
            .relative()
            .w_full()
            .h(hit)
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(Meter::new(self.reading).thin().color(self.fill))
            .child(thumb)
    }
}

/// Show a drag preview without adding a row or moving the track. With a
/// floating preview, make room in the header as it approaches either label.
pub fn limit_header(
    name: impl Into<gpui::SharedString>,
    reading: impl Into<gpui::SharedString>,
    color: Hsla,
    preview: impl Into<gpui::SharedString>,
    slider: LimitSlider,
    cx: &App,
) -> Div {
    let c = &cx.theme().colors;
    let inline = slider.dragging && slider.handle == Handle::Tick;
    let floating = slider.dragging && slider.handle == Handle::Round;
    let at = slider.position;
    let preview = preview.into();
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .when(floating && at < 0.45, |d| d.invisible())
                .child(name.into()),
        )
        .child(
            div()
                .text_ui(TypeSize::Caption)
                .when(floating && at > 0.4, |d| d.invisible())
                .text_color(if inline { c.accent_text } else { color })
                .child(if inline { preview.clone() } else { reading.into() }),
        );
    div().flex().flex_col().child(head).child(slider.strip(cx).when(floating, |d| {
        d.child(
            div()
                .absolute()
                .bottom(space::S5)
                .left(relative(at.clamp(0.12, 0.88)))
                .ml(-scaled(space::S6) - space::S1)
                .child(crate::menu::tooltip_frame(preview, None, cx)),
        )
    }))
}

/// Already selected marks in display order. Unknown providers keep their place.
pub fn provider_stack(marks: impl IntoIterator<Item = Option<Mark>>, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div().flex_none().flex().items_center().children(marks.into_iter().enumerate().map(|(i, mark)| {
        let face = match mark {
            Some(mark) => mark.size(space::S3).into_any_element(),
            None => Icon::new(IconName::Bot).size(IconSize::XSmall).color(c.icon).into_any_element(),
        };
        div()
            .flex_none()
            .size(space::S5)
            .rounded(radius::PILL)
            .ml(if i == 0 { gpui::px(0.) } else { -space::S1 })
            .bg(c.elevated)
            .border_1()
            .border_color(c.border_strong)
            .flex()
            .items_center()
            .justify_center()
            .child(face)
    }))
}

/// Sits below an unchanged usage row. Only the cap drives this track, since
/// the meter above it measures remaining allowance in the opposite direction.
pub fn pause_control(handle: Handle, cap: Option<f32>, words: impl Into<gpui::SharedString>, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let slider = LimitSlider {
        reading: cap.unwrap_or(0.),
        fill: c.text_muted,
        position: cap.unwrap_or(1.),
        handle,
        dragging: false,
        ink: if cap.is_some() { c.text } else { c.text_muted },
    }
    .strip(cx);
    let label = div().text_ui(TypeSize::Caption).text_color(c.text).text_right().child(words.into());
    let row = div().flex().px(space::S3).pb(space::S1);
    match handle {
        Handle::Tick => row.flex_col().child(slider).child(label),
        Handle::Round => row
            .items_center()
            .gap(space::S4)
            .child(div().flex_1().child(slider))
            .child(label.w(scaled(space::S10 * 3.))),
    }
}

/// One scale for the live meter and pause position. The caller supplies one
/// readout per window, either current usage or the pause setting.
#[derive(Clone, Copy)]
pub enum PauseReadout {
    Header,
    Columns,
}

pub struct UsageTrack {
    pub name: gpui::SharedString,
    pub reset: gpui::SharedString,
    pub readout: gpui::SharedString,
    pub placement: PauseReadout,
    pub slider: LimitSlider,
}

impl UsageTrack {
    fn columns(first: Div, reset: Div, pause: Div) -> Div {
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(first.flex_1())
            .child(reset.w(scaled(space::S10 * 2.)).text_right())
            .child(pause.w(scaled(space::S10 * 2.)).text_right())
    }

    pub fn headings(cx: &App) -> Div {
        let label = |s| div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_muted).child(s);
        Self::columns(label("Window"), label("Resets"), label("Pause at")).px(space::S3).pt(space::S1_5)
    }

    pub fn row(self, cx: &App) -> Div {
        let c = &cx.theme().colors;
        let value = div()
            .text_ui(TypeSize::Caption)
            .text_color(if self.slider.dragging { c.accent_text } else { c.text })
            .child(self.readout);
        let name = div().text_ui(TypeSize::Small).medium().text_color(c.text).child(self.name);
        let reset = div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(self.reset);
        let head = match self.placement {
            PauseReadout::Header => {
                div().flex().gap(space::S2).items_center().child(name).child(reset.flex_1()).child(value)
            }
            PauseReadout::Columns => Self::columns(name, reset, value),
        };
        div().px(space::S3).pt(space::S1_5).flex().flex_col().child(head).child(self.slider.strip(cx))
    }
}
