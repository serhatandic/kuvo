//! The live faces of the sidebar, drawn over its list by themselves: as one blinks neither the list nor
//! the open chat is drawn again, and every face is where its row left room for it in every frame, cut
//! off with its list, with its mark over it and its row under the pointer.

use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, point, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const BOTS: [&str; 4] = ["bot_mira", "bot_inbox", "bot_release", "bot_docs"];

struct Open<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

/// The window in front with these pinned, each bot in the state given (else at rest).
fn open<'a>(pins: &[&str], states: &[(&str, serde_json::Value)], tall: f32, cx: &'a mut TestAppContext) -> (StandIn, Open<'a>) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in BOTS {
        let state = states.iter().find(|(of, _)| *of == bot).map_or_else(|| json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW - 3_600_000. }), |(_, state)| state.clone());
        stand_in.set_bot_now(bot, state);
    }
    stand_in.change_bots(|bots| bots.pins = Some(pins.iter().map(|id| (*id).to_owned()).collect()));
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(tall)));
    cx.update(|window, _| window.activate_window());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
    });
    cx.run_until_parked();
    (stand_in, Open { workspace, cx })
}

fn working() -> serde_json::Value {
    json!({ "working": 1, "asking": 0, "state": "working", "since": NOW })
}

fn asking() -> serde_json::Value {
    json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW })
}

impl Open<'_> {
    fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        self.cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
    }

    fn at(&mut self, selector: &str) -> Point<Pixels> {
        self.bounds(selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center()
    }

    /// One frame of the test clock, delivered.
    fn frame(&mut self) {
        self.cx.executor().advance_clock(Duration::from_micros(16_667));
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.simulate_next_frame(cx));
        self.cx.run_until_parked();
    }

    /// How often the faces, the list and the open chat were drawn in the next `seconds`.
    fn draws(&mut self, seconds: u32) -> (u64, usize, usize) {
        let all = |open: &mut Self| {
            let faces = open.cx.update(|_, cx| { let faces = kuvo::bot_face::faces(cx); let faces = faces.borrow(); faces.frames + faces.wakes });
            let (list, chat) = open.workspace.read_with(open.cx, |workspace, cx| (workspace.list_drawn(), workspace.bot_chat().map_or(0, |(_, chat)| chat.read(cx).drawn())));
            (faces, list, chat)
        };
        let before = all(self);
        (0..seconds * 60).for_each(|_| self.frame());
        let after = all(self);
        (after.0 - before.0, after.1 - before.1, after.2 - before.2)
    }

    /// Every face that's painted is exactly where its row has room for it, and shows only within the list.
    fn in_place(&mut self, room: impl Fn(&str) -> [String; 4]) -> usize {
        let list = self.bounds("sidebar-lists").expect("the list");
        let painted = self.workspace.read_with(self.cx, |workspace, _| workspace.faces_painted());
        for (id, at, seen) in &painted {
            let rows: Vec<_> = room(id).iter().filter_map(|selector| self.bounds(selector)).collect();
            assert!(rows.iter().any(|row| (row.origin - at.origin).x.abs() < px(0.1) && (row.origin - at.origin).y.abs() < px(0.1) && row.size == at.size), "{id}: painted at {at:?}, its row's room is {rows:?}");
            assert!(seen.top() >= list.top() && seen.bottom() <= list.bottom() && seen.left() >= list.left() && seen.right() <= list.right(), "{id}: cut off with the list");
        }
        painted.len()
    }

    fn placed(&mut self) -> usize {
        self.in_place(|id| [format!("bot-{id}-avatar"), format!("pin-{id}-face"), format!("bot-avatar-face-bot:{id}"), format!("bot-avatar-face-elsewhere:{id}")])
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        self.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        self.cx.simulate_mouse_move(from + point(px(6.), px(6.)), Some(MouseButton::Left), Modifiers::default());
        self.cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn let_go(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn sidebar_by(&mut self, by: f32) {
        let edge = self.at("sidebar-edge");
        let to = edge + point(px(by), px(0.));
        self.drag(edge, to);
        self.let_go(to);
    }
}

/// As rows, pinned with a mark at the corner, and as the narrow strip, at rest and at work.
#[gpui::test]
fn a_face_that_moves_draws_neither_the_list_nor_the_chat(cx: &mut TestAppContext) {
    let (_, mut open) = open(&["bot_release", "bot_docs"], &[("bot_docs", working()), ("bot_mira", working())], 900., cx);
    let row = open.at("bot-bot_mira");
    open.cx.simulate_click(row, Modifiers::default());
    open.cx.simulate_mouse_move(point(px(900.), px(500.)), None, Modifiers::default());
    assert!(open.workspace.read_with(open.cx, |workspace, _| workspace.bot_chat().is_some()));
    for narrow in [false, true] {
        if narrow {
            open.sidebar_by(-210.);
            open.cx.simulate_mouse_move(point(px(900.), px(500.)), None, Modifiers::default());
        }
        // (The message box's cursor blinks in the chat.)
        open.cx.update(|window, cx| window.blur(cx));
        open.draws(3);
        let (faces, list, chat) = open.draws(20);
        assert!(faces > 40, "they blink and breathe ({faces}), narrow: {narrow}");
        assert_eq!((list, chat), (0, 0), "narrow: {narrow}");
        assert!(open.placed() >= 4);
    }
}

/// With all at rest nothing at all is asked for between two blinks, and nothing with Reduce Motion.
#[gpui::test]
fn between_two_blinks_nothing_is_drawn(cx: &mut TestAppContext) {
    let (_, mut open) = open(&["bot_release"], &[], 900., cx);
    open.draws(3);
    let quiet = (0..60).filter(|_| open.draws(1).0 == 0).count();
    assert!(quiet >= 15, "seconds with nothing drawn: {quiet} of 60");
    open.cx.update(|_, cx| cx.set_reduce_motion(true));
    open.draws(2);
    assert_eq!(open.draws(20), (0, 0, 0));
}

/// Scrolled, resized, narrow, taken up and let go, as another comes: in every frame.
#[gpui::test]
fn a_face_is_where_its_row_is_in_every_frame(cx: &mut TestAppContext) {
    let (stand_in, mut open) = open(&["bot_mira"], &[("bot_docs", asking())], 420., cx);
    assert!(open.placed() >= 4);
    let (list, first) = (open.at("sidebar-lists"), open.bounds("bot-bot_inbox-avatar").unwrap());
    for _ in 0..12 {
        open.cx.simulate_event(ScrollWheelEvent { position: list, delta: ScrollDelta::Pixels(point(px(0.), px(-17.))), ..Default::default() });
        open.placed();
        open.frame();
        open.placed();
    }
    assert!(open.bounds("bot-bot_inbox-avatar").unwrap().top() < first.top() - px(20.), "it scrolled");
    // (And back up, for all to be seen.)
    open.cx.simulate_event(ScrollWheelEvent { position: list, delta: ScrollDelta::Pixels(point(px(0.), px(4_000.))), ..Default::default() });
    open.placed();

    open.cx.simulate_resize(size(px(1000.), px(800.)));
    open.placed();
    // Another pinned beside the one alone: that one moves over.
    stand_in.change_bots(|bots| bots.pins = Some(vec!["bot_mira".into(), "bot_docs".into()]));
    open.workspace.update_in(open.cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    open.cx.run_until_parked();
    for _ in 0..40 {
        open.placed();
        open.frame();
    }
    // Taken up and dropped on top.
    let (row, onto) = (open.at("bot-bot_inbox"), open.at("pin-bot_mira"));
    open.drag(row, onto);
    open.placed();
    open.frame();
    open.placed();
    open.let_go(onto);
    assert!(open.bounds("pin-bot_inbox").is_some());
    for _ in 0..10 {
        open.placed();
        open.frame();
    }
    for by in [60., -80., -200.] {
        open.sidebar_by(by);
        assert!(open.placed() >= 4, "{by}");
    }
    // Folded away, and back.
    open.cx.dispatch_action(kuvo::ToggleSidebar);
    open.cx.run_until_parked();
    assert!(open.bounds("sidebar-lists").is_none());
    open.cx.dispatch_action(kuvo::ToggleSidebar);
    open.cx.run_until_parked();
    assert!(open.placed() >= 4);
}

/// A mark at a face's corner lies over it, and a press on either is one on its row.
#[gpui::test]
fn a_mark_stays_at_its_faces_corner_and_a_press_on_it_reaches_the_row(cx: &mut TestAppContext) {
    let (_, mut open) = open(&["bot_docs"], &[("bot_docs", asking())], 900., cx);
    for narrow in [false, true] {
        if narrow {
            open.sidebar_by(-210.);
        }
        let (row, face) = if narrow { ("bot-avatar-bot:bot_docs", "bot-avatar-face-bot:bot_docs") } else { ("pin-bot_docs", "pin-bot_docs-face") };
        let (face, mark, row) = (open.bounds(face).unwrap(), open.bounds("bot-bot_docs-needs-you").expect("its mark"), open.bounds(row).unwrap());
        assert!(mark.center().x > face.center().x && mark.center().y > face.center().y && (mark.center().x - face.right()).abs() < px(9.), "{mark:?} at the corner of {face:?}");
        assert!(row.contains(&mark.center()));
        open.cx.simulate_mouse_move(mark.center(), None, Modifiers::default());
        open.placed();
        open.workspace.update_in(open.cx, |workspace, window, cx| workspace.show_area(Area::Sessions, window, cx));
        open.cx.run_until_parked();
        open.cx.simulate_click(mark.center(), Modifiers::default());
        open.cx.run_until_parked();
        assert_eq!(open.workspace.read_with(open.cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string())).as_deref(), Some("Docs Keeper"), "narrow: {narrow}");
    }
}
