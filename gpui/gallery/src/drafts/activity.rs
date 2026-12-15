//! The same conversation at three moments and the same account under hover and click.
//! Fixtures only. No app routes, persisted settings or session state.
use gpui::{
    App, Context, Div, IntoElement, ParentElement, Pixels, Render, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Divider, Icon, IconName, IconSize, Meter, OpensMark, Raised, StyledType, TypeSize,
    column_row,
    icon::Mark,
    limits::{Handle, LimitSlider, PauseReadout, UsageTrack, limit_header, pause_control, provider_stack},
    theme::{UI_FONT, space},
};

pub struct Activity(pub Handle);

#[derive(Clone, Copy, PartialEq)]
enum Moment {
    Unread,
    Dragging,
    Finished,
}

fn label(s: &'static str, cx: &App) -> Div {
    div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(s)
}

fn frame(width: Pixels, cx: &App) -> Div {
    div().flex_none().w(width).flex().flex_col().p(space::S1_5).popover_surface(cx)
}

fn row() -> Div {
    column_row().px(space::S2)
}

fn icon(name: IconName, cx: &App) -> Div {
    div()
        .w(space::S5)
        .flex()
        .justify_center()
        .child(Icon::new(name).size(IconSize::Nav).color(cx.theme().colors.text_faint))
}

fn activity(handle: Handle, moment: Moment, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let dragging = moment == Moment::Dragging;
    let unread = moment == Moment::Unread;
    let narrow = moment == Moment::Dragging;
    // The first reading is just shy of its old limit. Its fill is unchanged
    // both during the drag and after release.
    let (position, fill, ink) = match moment {
        Moment::Unread => (0.25, c.warning, c.warning),
        Moment::Dragging => (0.45, c.text_muted, c.accent),
        Moment::Finished => (0.45, c.text_muted, c.text),
    };
    let slider = LimitSlider { reading: 0.246, fill, position, handle, dragging, ink };
    let preview = match handle {
        Handle::Tick => "Limit 450k",
        Handle::Round => "450k",
    };
    let context = div().px(space::S2).pt(space::S2).child(limit_header(
        "Context",
        "246k of 1M",
        if unread { c.warning_text } else { c.text_muted },
        preview,
        slider,
        cx,
    ));
    let sessions = div()
        .flex()
        .flex_col()
        .child(
            row()
                .h(space::S6)
                .gap(space::S1_5)
                .child(label("Sessions", cx))
                .child(div().flex_1().text_ui(TypeSize::Caption).text_color(c.text_faint).child("2 working"))
                .child(label("Stop All", cx).text_ui(TypeSize::Caption)),
        )
        .children([("claude", "Sandbox views"), ("codex", "Join a computer")].map(|(service, name)| {
            row()
                .child(
                    div()
                        .flex()
                        .w(space::S5)
                        .justify_center()
                        .child(Mark::of_service(service).unwrap().size(space::S4)),
                )
                .child(name)
        }))
        .child(
            row()
                .child(icon(IconName::Check, cx))
                .child(div().flex_1().text_color(c.text_muted).child(if unread {
                    "60 finished"
                } else {
                    "61 finished"
                }))
                .when(unread, |d| d.child(div().text_color(c.danger).text_ui(TypeSize::Caption).child("1 failed")))
                .child(OpensMark::new().small()),
        );
    let (providers, status, done): (&[&str], _, _) = match moment {
        Moment::Unread => (&["claude", "codex", "grok"], "3 working", Some("4 done")),
        Moment::Dragging => (&["codex"], "1 working", Some("6 done")),
        Moment::Finished => (&["codex", "claude", "grok", "cursor"], "7 done", None),
    };
    let agents = div().flex().flex_col().child(row().h(space::S6).child(label("Subagents", cx))).child(
        row()
            .child(provider_stack(providers.iter().map(|name| Mark::of_service(name)), cx))
            .child(div().flex_1().text_color(if done.is_some() { c.text } else { c.text_muted }).child(status))
            .children(done.map(|words| div().text_color(c.text_muted).child(words)))
            .child(OpensMark::new().small()),
    );
    let processes = div()
        .flex()
        .flex_col()
        .child(
            row()
                .h(space::S6)
                .gap(space::S1_5)
                .child(label("Processes", cx))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("1 running")),
        )
        .child(
            row()
                .child(icon(IconName::Terminal, cx))
                .child(div().flex_1().child("cargo check"))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("now")),
        );
    frame(px(if narrow { 224. } else { 316. }), cx)
        .gap(space::S1_5)
        .child(context)
        .child(Divider::horizontal().strong())
        .child(sessions)
        .child(Divider::horizontal().strong())
        .child(agents)
        .child(Divider::horizontal().strong())
        .child(processes)
        .child(Divider::horizontal().strong())
        .child(row().child(icon(IconName::Sliders, cx)).child(label("Customize", cx)))
}

fn usage(handle: Handle, pinned: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let mark = || Mark::of_service("claude").unwrap().size(px(14.));
    let ring = div()
        .relative()
        .flex()
        .size(space::S8)
        .items_center()
        .justify_center()
        .child(kuvo_ui::small::ring(space::S8, space::S0_5, 0.58, c.success, c.border_strong))
        .child(mark());
    let mut card = account_head(cx);
    for (name, remaining, left, when, cap, pause) in [
        ("5 hours", 0.58, "58% left", "2h 10m", Some(0.8), "Pause at 80% used"),
        ("Week", 0.73, "73% left", "Fri 09:00", None, "Off"),
    ] {
        card = card.child(
            column_row()
                .child(div().flex_1().child(name))
                .child(Meter::new(remaining).thin().width(px(56.)).color(c.success))
                .child(div().w(kuvo_ui::theme::scaled(px(56.))).text_right().child(left))
                .child(div().w(px(72.)).text_right().text_color(c.text_muted).child(when)),
        );
        if pinned {
            card = card.child(pause_control(handle, cap, pause, cx));
        }
    }
    if pinned {
        card = with_insights(card);
    }
    div().flex().items_center().gap(space::S3).child(ring).child(card)
}

impl Render for Activity {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = &cx.theme().colors;
        let caption = |title| div().text_ui(TypeSize::Body).medium().text_color(c.text_muted).child(title);
        let stack = || div().flex().flex_col().gap(space::S3);
        div()
            .size_full()
            .bg(c.background)
            .font_family(UI_FONT)
            .text_color(c.text)
            .text_ui(TypeSize::Small)
            .flex()
            .flex_col()
            .p(space::S8)
            .gap(space::S6)
            .child(div().medium().text_ui(TypeSize::Title).child(match self.0 {
                Handle::Tick => "A   Full-width sliders",
                Handle::Round => "B   Compact sliders",
            }))
            .child(
                div()
                    .flex()
                    .gap(space::S6)
                    .children(
                        [
                            ("Failed session unread", Moment::Unread),
                            ("Opened · Dragging limit", Moment::Dragging),
                            ("All subagents done", Moment::Finished),
                        ]
                        .map(|(title, moment)| stack().child(caption(title)).child(activity(self.0, moment, cx))),
                    )
                    .child(
                        stack()
                            .child(caption("Hover over the usage circle"))
                            .child(usage(self.0, false, cx))
                            .child(div().pt(space::S3).child(caption("Click to pin")))
                            .child(usage(self.0, true, cx)),
                    ),
            )
    }
}

fn account_head(cx: &App) -> Div {
    let c = &cx.theme().colors;
    let mark = || Mark::of_service("claude").unwrap().size(px(14.));
    frame(px(340.), cx).child(
        column_row()
            .child(mark())
            .child(div().flex_1().medium().child("Claude · Work"))
            .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("Updated 3m ago"))
            .child(Icon::new(IconName::Refresh).size(IconSize::XSmall).color(c.text_muted)),
    )
}

fn with_insights(card: Div) -> Div {
    card.child(Divider::horizontal().strong().my(space::S1)).child(
        div()
            .flex()
            .justify_end()
            .child(Button::new("insights", "Insights").ghost().quiet().size(ButtonSize::Small).opens()),
    )
}

/// Pinned-only follow-up. Keep the earlier Activity comparisons reproducible.
pub struct Pinned;

#[derive(Clone, Copy, PartialEq)]
enum Adjustment {
    Rest,
    Lower,
    Off,
}

fn pinned(placement: PauseReadout, state: Adjustment, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let (cap, pause) = match state {
        Adjustment::Rest => (Some(0.8), "80% used"),
        Adjustment::Lower => (Some(0.65), "65% used"),
        Adjustment::Off => (None, "Off"),
    };
    let mut card = account_head(cx);
    if let PauseReadout::Columns = placement {
        card = card.child(UsageTrack::headings(cx));
    }
    for (name, reset, long_reset, reading, current, position, setting, dragging) in [
        ("5 hours", "2h 10m", "Resets in 2h 10m", 0.42, "42% used", cap, pause, state != Adjustment::Rest),
        ("Week", "Fri 09:00", "Resets Fri 09:00", 0.27, "27% used", None, "Off", false),
    ] {
        let (when, readout) = match placement {
            PauseReadout::Header => {
                let words = match (dragging, position) {
                    (true, Some(_)) => format!("Pause at {setting}"),
                    (true, None) => setting.to_owned(),
                    (false, None) => format!("{current}  ·  Off"),
                    (false, Some(_)) => current.to_owned(),
                };
                let when = if TypeSize::Caption.size() > px(13.) { reset } else { long_reset };
                (when, words)
            }
            PauseReadout::Columns => (reset, setting.to_owned()),
        };
        let slider = LimitSlider {
            reading,
            fill: c.success,
            position: position.unwrap_or(1.),
            handle: Handle::Tick,
            dragging,
            ink: if dragging {
                c.accent
            } else if position.is_some() {
                c.text
            } else {
                c.text_muted
            },
        };
        card = card.child(
            UsageTrack { name: name.into(), reset: when.into(), readout: readout.into(), placement, slider }.row(cx),
        );
    }
    with_insights(card)
}

impl Render for Pinned {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = &cx.theme().colors;
        let line = |title, placement| {
            div().flex().flex_col().gap(space::S3).child(div().text_ui(TypeSize::Body).medium().child(title)).child(
                div().flex().items_start().gap(space::S6).children(
                    [Adjustment::Rest, Adjustment::Lower, Adjustment::Off].map(|state| pinned(placement, state, cx)),
                ),
            )
        };
        div()
            .size_full()
            .bg(c.background)
            .font_family(UI_FONT)
            .text_color(c.text)
            .text_ui(TypeSize::Small)
            .flex()
            .flex_col()
            .p(space::S8)
            .gap(space::S6)
            .child(
                div().flex().gap(space::S6).children(
                    ["At rest", "Dragging in 5% steps", "Dragging to Off"]
                        .map(|state| div().w(px(340.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(state)),
                ),
            )
            .child(line("A1   Show usage", PauseReadout::Header))
            .child(line("A2   Show the pause setting", PauseReadout::Columns))
    }
}
