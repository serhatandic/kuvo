//! Going to a match, frame by frame: the first frame drawn after a key is already the last one.
use super::*;
use crate::{
    stand_in::{Replies, StandIn},
    workspace::Workspace,
};
use gpui::{Modifiers, MouseButton, Point, TestAppContext, VisualTestContext, point, size};
use kuvo_box::Conversation;
use kuvo_ui::{Appearance, Theme, selection::Spot};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.;
const SESSION: &str = "ses_signup";
/// The paragraphs of the long thought that have the words.
const HITS: [usize; 3] = [30, 150, 270];

struct Shown<'a> {
    view: Entity<ConversationView>,
    chat: Conversation,
    cx: &'a mut VisualTestContext,
}

/// What a frame shows: the words in the middle of the view with how high they are, and where the
/// match it's at was drawn.
#[derive(Clone, Debug, PartialEq)]
struct Frame {
    middle: Option<(Spot, Point<Pixels>)>,
    hit: Option<Point<Pixels>>,
}

fn thought() -> String {
    (0..300)
        .map(|i| if HITS.contains(&i) { format!("Paragraph {i}: connecting your lamp.") } else { format!("Paragraph {i} of the thought.") })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Twenty questions, a turn with a very long thought (folded, as it is once it's done), and more.
fn long() -> Vec<Value> {
    let mut rows: Vec<Value> = (0..20)
        .map(|i| {
            let words = if i == 4 { "Is it connecting your lamp?".into() } else { format!("Question {i}") };
            json!({"type":"user","id":format!("q{i:02}"),"time":{"created":NOW - 90_000. + i as f64},"text":words})
        })
        .collect();
    rows.push(json!({"type":"assistant","id":"thinks","time":{"created":NOW - 60_000.,"completed":NOW - 50_000.},"finish":"stop","content":[
        {"type":"reasoning","text":thought(),"time":{"created":NOW - 60_000.,"completed":NOW - 55_000.}},
        {"type":"text","text":"It’s done."}
    ]}));
    rows.extend((0..20).map(|i| json!({"type":"user","id":format!("r{i:02}"),"time":{"created":NOW - 40_000. + i as f64},"text":format!("After {i}")})));
    rows
}

fn open(cx: &mut TestAppContext, rows: Vec<Value>, running: bool) -> Shown<'_> {
    cx.update(|cx| {
        Theme::init(Appearance::Dark, cx);
        crate::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(700.)));
    let view = workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
        workspace.conversation().unwrap().clone()
    });
    let mut newest: Vec<Message> = serde_json::from_value(Value::Array(rows)).unwrap();
    newest.reverse();
    let mut chat = Conversation::new(SESSION, kuvo_box::Where::Engine);
    chat.catch_up(newest, None, &[], Some(running));
    let mut it = Shown { view, chat, cx };
    it.hand_on();
    let transcript = it.view.read_with(it.cx, |view, _| view.transcript.clone());
    it.cx.update(|window, cx| window.focus(&transcript, cx));
    // (The room under the last message settles over the first frames.)
    for _ in 0..5 {
        it.cx.executor().advance_clock(Duration::from_millis(200));
        it.frames();
    }
    let settled = it.frames();
    assert!(settled.iter().all(|frame| *frame == settled[0]), "still opening: {settled:?}");
    it
}

impl Shown<'_> {
    fn hand_on(&mut self) {
        let chat = self.chat.clone();
        self.view.update(self.cx, |view, cx| view.take(ConversationUpdate::Conversation(chat), cx));
        self.cx.run_until_parked();
    }

    fn frame(&mut self) -> Frame {
        self.view.read_with(self.cx, |view, _| Self::drawn(view))
    }

    fn drawn(view: &ConversationView) -> Frame {
        let (top, bottom) = Self::clear(view);
        let middle = point(view.list.list_state().viewport_bounds().center().x, (top + bottom) / 2.);
        let middle = view.selection.spot_at(middle);
        let hit = view.search.as_ref().and_then(|search| search.spot());
        let drawn = |spot: &Spot| view.selection.point_for(&spot.unit, spot.offset);
        Frame { middle: middle.and_then(|spot| drawn(&spot).map(|at| (spot, at))), hit: hit.as_ref().and_then(drawn) }
    }

    /// Between what floats over the top and the composer.
    fn clear(view: &ConversationView) -> (Pixels, Pixels) {
        let bounds = view.list.list_state().viewport_bounds();
        let over = if view.search.is_some() { find::inset() } else { px(0.) };
        (bounds.top() + over, bounds.bottom() - view.list.bottom_inset())
    }

    /// What's to be done now, one task at a time, so nothing drawn on the way goes unseen.
    fn tasks(&mut self, frames: &mut Vec<Frame>) {
        loop {
            let more = self.cx.executor().tick();
            frames.push(self.frame());
            if !more {
                return;
            }
        }
    }

    /// The next frames, one at a time.
    fn frames(&mut self) -> Vec<Frame> {
        let mut frames = vec![self.frame()];
        self.tasks(&mut frames);
        for _ in 0..6 {
            self.cx.executor().advance_clock(Duration::from_millis(16));
            self.cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.refresh();
            });
            self.tasks(&mut frames);
        }
        frames
    }

    /// Presses `keys`: the first frame after each is where it stays.
    fn press(&mut self, keys: &str) -> Frame {
        for key in keys.split(' ') {
            // (Drawn before anything else is done, which could draw over it.)
            let view = self.view.clone();
            let first = self.cx.update(|window, cx| {
                window.dispatch_keystroke(gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap(), cx);
                window.refresh();
                window.draw(cx).clear(cx);
                Self::drawn(view.read(cx))
            });
            for (n, frame) in self.frames().iter().enumerate() {
                assert_eq!(*frame, first, "after {key}, frame {n} shows another place than the first");
            }
        }
        self.frame()
    }

    /// Presses `keys`, which move nothing at all.
    fn press_in_place(&mut self, keys: &str) {
        let before = self.frame();
        let after = self.press(keys);
        assert_eq!(after.middle, before.middle, "{keys} moved the conversation");
        self.sees_hit();
    }

    /// The match it's at is drawn clear of the find bar and the composer.
    fn sees_hit(&mut self) {
        let hit = self.frame().hit.expect("the match is drawn");
        let (top, bottom) = self.view.read_with(self.cx, |view, _| Self::clear(view));
        assert!(top < hit.y && hit.y < bottom, "the match is at {:?}, not between {top:?} and {bottom:?}", hit.y);
    }

    fn says(&mut self, count: &'static str) {
        assert!(self.cx.debug_bounds(count).is_some(), "not {count}");
    }

    fn streams(&mut self, message: &str, words: &str) {
        self.chat.apply(&json!({"type":"session.text.delta","data":{"sessionID":SESSION,"assistantMessageID":message,"ordinal":0,"delta":words}}));
        self.hand_on();
    }

    fn follows(&mut self) -> bool {
        self.view.read_with(self.cx, |view, _| view.list.is_following())
    }
}

const CONNECTING: &str = "c o n n e c t i n g space y o u";

#[gpui::test]
fn typing_on_moves_nothing_while_the_match_is_in_view(cx: &mut TestAppContext) {
    let mut it = open(cx, long(), false);
    // (The first letters are found in the thought, which opens for them.)
    it.press("secondary-f");
    it.press(CONNECTING);
    it.says("find-4-of-4");
    it.sees_hit();
    it.press_in_place("r");
    it.press_in_place("space l a m p");
    it.press_in_place("backspace backspace backspace");
    it.says("find-4-of-4");
}

#[gpui::test]
fn a_match_elsewhere_is_shown_in_one_step(cx: &mut TestAppContext) {
    let mut it = open(cx, long(), false);
    it.press("secondary-f");
    it.press(CONNECTING);
    // Up the same thought, to another message, round to the newest, and back.
    for (key, count) in [("enter", "find-3-of-4"), ("enter", "find-2-of-4"), ("enter", "find-1-of-4"), ("enter", "find-4-of-4"), ("shift-enter", "find-1-of-4"), ("shift-enter", "find-2-of-4"), ("shift-enter", "find-3-of-4")] {
        let before = it.frame();
        assert_ne!(it.press(key).middle, before.middle);
        it.says(count);
        it.sees_hit();
    }
    // Other words from there: to their newest match, in one step too.
    it.press("r");
    it.says("find-4-of-4");
    it.sees_hit();
}

#[gpui::test]
fn a_folded_block_opens_at_its_match(cx: &mut TestAppContext) {
    for running in [false, true] {
        let mut it = open(cx, long(), running);
        assert!(it.view.read_with(it.cx, |view, _| view.units().iter().flat_map(|(_, units)| units).all(|unit| !unit.text.contains("Paragraph"))), "it's folded");
        it.press("secondary-f");
        for key in "p a r a g r a p h space 1 5 0".split(' ') {
            it.press(key);
            it.sees_hit();
        }
        it.says("find-1-of-1");
    }
}

#[gpui::test]
fn a_match_stays_while_the_reply_goes_on_under_it(cx: &mut TestAppContext) {
    let mut rows = long();
    let reply = (0..40).map(|i| if i == 36 { "It goes on connecting your lamp.".into() } else { format!("Line {i} of the reply.") }).collect::<Vec<_>>().join("\n\n");
    rows.push(json!({"type":"assistant","id":"writes","time":{"created":NOW - 1000.},"content":[{"type":"text","text":reply}]}));
    let mut it = open(cx, rows, true);
    assert!(it.follows());
    it.press("secondary-f");
    it.press_in_place("c o n n");
    it.press_in_place("e c t");
    it.says("find-5-of-5");
    let stays = |it: &mut Shown<'_>| {
        let before = it.frame();
        for n in 0..12 {
            it.streams("writes", &format!("\n\nOne more line, the {n}th."));
            for frame in it.frames() {
                assert_eq!(frame, before, "the match moved as the reply went on");
            }
        }
        it.sees_hit();
    };
    stays(&mut it);
    it.press_in_place("i n g");
    for _ in 0..4 {
        it.press("enter");
        it.sees_hit();
        stays(&mut it);
    }
    // Closed, it's back at the latest and goes on following it.
    it.press("escape");
    assert!(it.follows());
    it.streams("writes", "\n\nNearly there.");
    assert!(it.follows());
    // Scrolled down to it with Find still open, too.
    it.press("secondary-f");
    it.press("l a m p");
    assert!(!it.follows());
    let position = it.view.read_with(it.cx, |view, _| view.list.list_state().viewport_bounds().center());
    it.cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-90_000.))), ..Default::default() });
    it.streams("writes", "\n\nThe end.");
    assert!(it.follows());
}

#[gpui::test]
fn closing_goes_back_to_where_it_was_in_one_step(cx: &mut TestAppContext) {
    let mut it = open(cx, long(), false);
    it.view.update(it.cx, |view, cx| view.reveal_message("q08", cx));
    it.cx.run_until_parked();
    let frames = it.frames();
    assert!(frames.iter().all(|frame| *frame == frames[0]), "{frames:?}");
    let before = it.frame();
    it.press("secondary-f");
    it.press(CONNECTING);
    it.press("enter");
    assert_ne!(it.frame().middle, before.middle);
    assert_eq!(it.press("escape").middle, before.middle);
}

#[gpui::test]
fn selecting_on_from_out_of_view_comes_back_to_it_in_one_step(cx: &mut TestAppContext) {
    let words = (0..200).map(|i| format!("Line {i} here")).collect::<Vec<_>>().join("\n");
    let mut it = open(cx, vec![json!({"type":"assistant","id":"tall","time":{"created":NOW,"completed":NOW + 1.},"finish":"stop","content":[{"type":"text","text":format!("```\n{words}\n```")}]})], false);
    let at = it.frame().middle.unwrap().1 - point(px(40.), px(0.));
    it.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    it.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    let before = it.frame();
    // (In view it moves nothing.)
    assert_eq!(it.press("shift-down").middle, before.middle);
    assert!(it.view.read_with(it.cx, |view, _| view.selection.end_bounds().is_some()), "something's selected");
    it.view.update(it.cx, |view, cx| {
        view.list.scroll_by(px(-1500.));
        cx.notify();
    });
    it.cx.run_until_parked();
    it.press("shift-right");
    let (end, view) = it.view.read_with(it.cx, |view, _| (view.selection.end_bounds().expect("it's in view"), Shown::clear(view)));
    assert!(view.0 <= end.top() && end.bottom() <= view.1);
}

#[gpui::test]
fn words_far_along_a_wide_line_are_shown_in_one_step(cx: &mut TestAppContext) {
    let wide = format!("```\nstart {}finish\n```", "wide ".repeat(80));
    let mut rows = long();
    rows.insert(3, json!({"type":"assistant","id":"wide","time":{"created":NOW - 89_997.5,"completed":NOW - 89_997.},"finish":"stop","content":[{"type":"text","text":wide}]}));
    let mut it = open(cx, rows, false);
    it.press("secondary-f");
    it.press("f i n i s h");
    it.sees_hit();
    let hit = it.frame().hit.unwrap();
    let right = it.view.read_with(it.cx, |view, _| view.list.list_state().viewport_bounds().right());
    assert!(hit.x < right, "it's at {:?}, past {right:?}", hit.x);
    it.press("secondary-a");
    it.press("s t a r t space w");
    it.sees_hit();
}
