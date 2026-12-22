//! Exercise the actual animation wrapper, including its frame scheduling and keyed state.
use std::{cell::Cell, rc::Rc, time::Duration};
use gpui::{div, px, size, AnyElement, App, AppContext as _, Context, IntoElement, InteractiveElement, ParentElement, Render, Styled, TestAppContext, Window, WindowHandle};
use crate::{ActiveTheme as _, Appearance, Theme};
use crate::icon::{IconName, IconSize};
use crate::motion::{Direction, MotionExt};
use crate::small::{spinner, turning};

struct Popover {
    renders: Rc<Cell<usize>>,
    pulse: bool,
}

impl Render for Popover {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let card = div().id("usage-card").w(px(120.)).h(px(80.));
        if self.pulse {
            card.pulsing().into_any_element()
        } else {
            card.animate_in(Direction::FromBottom, true).into_any_element()
        }
    }
}

fn frame(window: WindowHandle<Popover>, cx: &mut TestAppContext) -> usize {
    let count = window.update(cx, |_, window, cx| window.simulate_next_frame(cx)).unwrap();
    cx.run_until_parked();
    count
}

#[gpui::test]
fn completed_popover_stops_requesting_frames_and_does_not_restart(cx: &mut TestAppContext) {
    let renders = Rc::new(Cell::new(0));
    let window = cx.open_window(size(px(200.), px(200.)), {
        let renders = renders.clone();
        move |_, _| Popover { renders, pulse: false }
    });
    cx.run_until_parked();
    // A real animation must be running before we test that it comes to rest.
    assert!(frame(window, cx) > 0);
    cx.executor().advance_clock(Duration::from_millis(200));
    assert!(frame(window, cx) > 0);
    assert_eq!(frame(window, cx), 0);
    let settled_renders = renders.get();
    cx.executor().advance_clock(Duration::from_secs(10));
    assert_eq!(frame(window, cx), 0);
    assert_eq!(renders.get(), settled_renders);

    // An unrelated update retains the animation's stable identity and completed state.
    window.update(cx, |_, _, cx| cx.notify()).unwrap();
    cx.run_until_parked();
    assert!(renders.get() > settled_renders);
    assert_eq!(frame(window, cx), 0);
}

#[gpui::test]
fn reduced_motion_schedules_no_entrance_or_pulse_frames(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    for pulse in [false, true] {
        let window = cx.open_window(size(px(200.), px(200.)), move |_, _| Popover {
            renders: Rc::new(Cell::new(0)), pulse,
        });
        cx.run_until_parked();
        assert_eq!(frame(window, cx), 0);
        cx.executor().advance_clock(Duration::from_secs(3));
        assert_eq!(frame(window, cx), 0);
    }
}

/// A list of `rows` things under way, each with its mark.
struct AtWork {
    renders: Rc<Cell<usize>>,
    rows: usize,
    mark: fn(usize, &App) -> AnyElement,
}

impl Render for AtWork {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        div().children((0..self.rows).map(|n| (self.mark)(n, cx)).collect::<Vec<_>>())
    }
}

/// How often a window with `rows` of `mark` draws, and how many frames it asks for, in ten seconds
/// of a 60 Hz display.
fn ten_seconds(rows: usize, mark: fn(usize, &App) -> AnyElement, cx: &mut TestAppContext) -> (usize, usize) {
    let renders = Rc::new(Cell::new(0));
    let counted = renders.clone();
    let window = cx.add_window(move |_, _| AtWork { renders: counted, rows, mark });
    cx.run_until_parked();
    let before = renders.get();
    let mut asked = 0;
    for _ in 0..600 {
        cx.executor().advance_clock(Duration::from_secs(1) / 60);
        cx.run_until_parked();
        asked += cx.update_window(window.into(), |_, window, cx| window.simulate_next_frame(cx)).unwrap();
        cx.run_until_parked();
    }
    (renders.get() - before, asked)
}

/// A spinner in the sidebar made its whole window draw sixty times a second.
#[gpui::test]
fn spinners_turn_without_drawing_their_window_again(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let spins: fn(usize, &App) -> AnyElement = |n, cx| spinner(("spin", n), IconSize::Nav, cx.theme().colors.text_muted).into_any_element();
    let turns: fn(usize, &App) -> AnyElement = |n, cx| turning(("turn", n), IconName::Refresh, IconSize::Nav, cx.theme().colors.text_muted).into_any_element();
    for (rows, mark) in [(1, spins), (12, spins), (1, turns)] {
        assert_eq!(ten_seconds(rows, mark, cx), (0, 0), "{rows} rows");
    }
}

/// What pulses while something loads is drawn at one low, steady rate, however many there are.
#[gpui::test]
fn pulses_share_a_low_rate(cx: &mut TestAppContext) {
    let pulses: fn(usize, &App) -> AnyElement = |n, _| div().id(("pulse", n)).size(px(10.)).pulsing().into_any_element();
    for rows in [1, 12] {
        let (drawn, asked) = ten_seconds(rows, pulses, cx);
        assert!((100..=150).contains(&drawn), "{rows} rows drew {drawn} times in ten seconds");
        assert_eq!(asked, 0, "none asks for every frame");
    }
}
