//! A trackpad gesture over what scrolls sideways in a conversation, as the system sends it: many
//! small events that are never quite straight. It moves one way only, the one it began in.

use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Pixels, Point, Render, ScrollDelta, ScrollEvent, ScrollHandle,
    StatefulInteractiveElement, Styled,
    TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px, size,
};
use kuvo_ui::{
    Appearance, ScrollsSideways, Theme,
    chat_list::{ChatListState, chat_list},
    code_block::CodeBlock,
    markdown::{Markdown, Selectable},
    output::{DiffView, OutputWell, parse_patch},
    selection::{SelectionArea, SelectionState, UnitId},
};

const LONG: &str = "Compiling kuvo-box v0.1.0 (/Users/sam/tmp/sol/box/crates/kuvo_box) with every feature, every test and the end of a line that is far wider than the chat";
const PATCH: &str = "@@ -1,1 +1,2 @@\n fn keep() {}\n+description: a memory that says what it holds in one long line, far wider than the chat it is shown in, and then some\n";
const TABLE: &str = "| Screen | Light | Dark | Width | Height | Where it's kept |\n|---|---|---|---|---|---|\n| insights | yes | yes | 1280 | 960 | shots/insights.png |\n";

/// Everything a message can hold that scrolls sideways, and a block with nothing to scroll.
const WIDE: [&str; 4] = ["code", "output", "diff", "table"];
const NARROW: &str = "narrow";
const WORDS: &str = "words";
const ITEMS: [&str; 7] = [WORDS, "code", "output", "diff", "table", NARROW, "after"];

struct Chat {
    list: ChatListState,
    selection: SelectionState,
    focus: FocusHandle,
}

impl Render for Chat {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let selection = self.selection.clone();
        let list = chat_list(&self.list, move |ix, _, _| -> AnyElement {
            let name = ITEMS[ix];
            let marks = Selectable::new(selection.clone(), name, &[]);
            let block = match name {
                "code" => CodeBlock::new(name, LONG).selectable(Some((selection.clone(), UnitId::new(name.to_owned(), &[])))).into_any_element(),
                "narrow" => CodeBlock::new(name, "ls").selectable(Some((selection.clone(), UnitId::new(name.to_owned(), &[])))).into_any_element(),
                "output" => OutputWell::new(name, LONG).command("cargo build").selectable(marks).into_any_element(),
                "diff" => DiffView::new(name, Rc::new(parse_patch(PATCH))).selectable(marks).into_any_element(),
                "table" => Markdown::new(name, TABLE).selectable(marks).into_any_element(),
                _ => div().h(px(500.)).into_any_element(),
            };
            div().w_full().debug_selector(move || name.into()).child(block).into_any_element()
        });
        SelectionArea::new(self.selection.clone(), self.focus.clone(), div().size_full().child(list))
    }
}

struct Trackpad<'a> {
    cx: &'a mut VisualTestContext,
    selection: SelectionState,
    at: Point<Pixels>,
}

/// A chat 400 wide with all of it in view and room to scroll up and down.
fn chat(cx: &mut TestAppContext) -> Trackpad<'_> {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo_ui::bind_keys(cx);
    });
    let selection = SelectionState::new();
    let theirs = selection.clone();
    let (_, cx) = cx.add_window_view(move |_, cx| Chat { list: ChatListState::new(ITEMS.len(), cx), selection: theirs, focus: cx.focus_handle() });
    cx.simulate_resize(size(px(400.), px(900.)));
    cx.run_until_parked();
    let mut pad = Trackpad { cx, selection, at: point(px(100.), px(300.)) };
    pad.send(ScrollDelta::Lines(point(0., 10.)), TouchPhase::Moved);
    pad
}

impl Trackpad<'_> {
    fn send(&mut self, delta: ScrollDelta, touch_phase: TouchPhase) {
        self.cx.simulate_event(ScrollEvent { position: self.at, delta, touch_phase, ..Default::default() });
        self.cx.run_until_parked();
    }

    fn moves(&mut self, phase: TouchPhase, steps: &[(f32, f32)]) {
        for (x, y) in steps {
            self.send(ScrollDelta::Pixels(point(px(*x), px(*y))), phase);
            self.wait(8);
        }
    }

    /// Two fingers: down with the first step, moved with the rest, and lifted.
    fn swipe(&mut self, steps: &[(f32, f32)]) {
        self.down(steps);
        self.moves(TouchPhase::Ended, &[(0., 0.)]);
    }

    fn down(&mut self, steps: &[(f32, f32)]) {
        self.moves(TouchPhase::Started, &steps[..1]);
        self.moves(TouchPhase::Moved, &steps[1..]);
    }

    /// What follows once they've lifted.
    fn glide(&mut self, steps: &[(f32, f32)]) {
        self.moves(TouchPhase::Moved, steps);
    }

    fn wait(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
    }

    fn over(&mut self, name: &'static str) {
        let bounds = self.cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is in view"));
        self.at = point(px(100.), bounds.bottom() - px(20.));
    }

    /// How far down the chat is, by where its first block is.
    fn chat(&mut self) -> f32 {
        self.cx.debug_bounds("code").expect("in view").top().into()
    }

    /// Where the start of a block's words is, sideways.
    fn block(&mut self, name: &'static str) -> f32 {
        let path: &[u32] = match name {
            "code" | "narrow" => &[],
            "table" => &[0, 0, 1],
            _ => &[1],
        };
        let unit = UnitId::new(name.to_owned(), path);
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        self.selection.point_for(&unit, 0).unwrap_or_else(|| panic!("{name} is drawn")).x.into()
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

#[gpui::test]
fn a_sideways_swipe_keeps_the_chat_still(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    for name in WIDE {
        pad.over(name);
        let (chat, block) = (pad.chat(), pad.block(name));
        pad.swipe(&[(-2., 0.), (-6., 1.), (-14., -2.), (-9., 3.), (-3., 4.), (-1., 2.)]);
        assert_eq!(pad.chat(), chat, "{name}: the chat stayed");
        assert!(near(pad.block(name), block - 35.), "{name} moved all the way, its first movement too: {block} to {}", pad.block(name));
        // The fingers are off; it glides on, still a little up and down.
        pad.glide(&[(-10., 2.), (-6., -1.), (-2., 1.), (0., 1.), (0., 0.)]);
        assert_eq!(pad.chat(), chat, "{name}: nor did its glide move the chat");
        assert!(near(pad.block(name), block - 53.), "{name} glided");
    }
}

#[gpui::test]
fn at_its_end_a_block_still_keeps_the_gesture(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    for name in WIDE {
        pad.over(name);
        let (chat, start) = (pad.chat(), pad.block(name));
        // Already at its left end.
        pad.swipe(&[(3., 1.), (12., 3.), (9., -5.), (2., 6.)]);
        assert_eq!((pad.chat(), pad.block(name)), (chat, start), "{name}: nothing moved past the start");
        // And past its right end.
        pad.swipe(&[(-3., 0.), (-4000., 3.), (-20., 4.), (-8., 5.)]);
        pad.glide(&[(-9., 3.), (-1., 2.)]);
        let end = pad.block(name);
        assert!(pad.chat() == chat && end < start - 40., "{name}: only the block moved");
        // Back from there at once.
        pad.swipe(&[(4., 1.), (10., 1.)]);
        assert!(pad.chat() == chat && near(pad.block(name), end + 14.), "{name}: back by as much as it was moved");
    }
}

#[gpui::test]
fn up_and_down_scrolls_the_chat_wherever_the_pointer_is(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    for name in WIDE {
        pad.over(name);
        let (chat, block) = (pad.chat(), pad.block(name));
        // (One step is far more sideways than down: the fingers' turn, not a new gesture.)
        pad.swipe(&[(0., 1.), (1., 7.), (-3., 12.), (-9., 2.), (2., 6.)]);
        pad.glide(&[(-1., 5.), (-7., 2.), (0., 0.)]);
        assert!(near(pad.chat(), chat + 35.), "{name}: the chat took every step: {chat} to {}", pad.chat());
        assert_eq!(pad.block(name), block, "{name} stayed");
        pad.over(name);
        pad.swipe(&[(0., -10.), (1., -25.)]);
        assert!(near(pad.chat(), chat), "{name}: and back");
    }
}

#[gpui::test]
fn a_diagonal_start_goes_where_the_fingers_go(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.over("code");
    let (chat, block) = (pad.chat(), pad.block("code"));
    // The first touch reads as down, by a pixel; the swipe is sideways, and none of it is lost.
    pad.swipe(&[(-1., 1.), (-3., 1.), (-12., 2.), (-9., 4.)]);
    assert!(near(pad.block("code"), block - 25.), "all of it: {block} to {}", pad.block("code"));
    assert!((pad.chat() - chat).abs() <= 1., "at most the first pixel");
    // And the other way about: the block goes back to where it was.
    let (chat, block) = (pad.chat(), pad.block("code"));
    pad.swipe(&[(-2., 1.), (-1., 6.), (-2., 14.), (-1., 9.)]);
    assert_eq!(pad.block("code"), block, "the block is where it was");
    assert!(near(pad.chat(), chat + 29.), "the chat scrolled");
}

#[gpui::test]
fn a_new_gesture_right_after_a_glide_goes_its_own_way(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.over("code");
    let (chat, block) = (pad.chat(), pad.block("code"));
    pad.swipe(&[(-4., 0.), (-20., 2.)]);
    pad.glide(&[(-8., 1.), (-4., 1.)]);
    pad.swipe(&[(0., 2.), (1., 16.)]);
    pad.glide(&[(1., 6.)]);
    assert!(near(pad.chat(), chat + 24.) && near(pad.block("code"), block - 36.), "down, after sideways");
    pad.swipe(&[(-3., 0.), (-9., 2.)]);
    assert!(near(pad.chat(), chat + 24.) && near(pad.block("code"), block - 48.), "sideways, after down");
}

#[gpui::test]
fn a_gesture_lasts_until_the_fingers_lift(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.over("code");
    let (chat, block) = (pad.chat(), pad.block("code"));
    pad.down(&[(-4., 0.), (-20., 2.)]);
    pad.wait(3_000);
    // (They rested, then went on; and the pointer isn't over the block any more.)
    pad.moves(TouchPhase::Moved, &[(-1., 3.), (-6., 2.)]);
    pad.over(NARROW);
    pad.moves(TouchPhase::Moved, &[(-2., 5.), (-7., 2.)]);
    assert!(pad.chat() == chat && near(pad.block("code"), block - 40.));
}

/// Begun over words, it's the chat's to the end, whatever comes under the pointer.
#[gpui::test]
fn a_gesture_begun_elsewhere_isnt_taken_over(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.over("code");
    let (chat, block, code) = (pad.chat(), pad.block("code"), pad.at);
    pad.at = point(px(100.), px(20.));
    pad.down(&[(0., 2.), (1., 12.)]);
    pad.at = code;
    pad.moves(TouchPhase::Moved, &[(-8., 1.), (-3., 2.), (0., 9.)]);
    assert!(near(pad.chat(), chat + 26.) && pad.block("code") == block);
}

/// A touchpad that doesn't say when the fingers lift (Linux): a pause ends the gesture.
#[gpui::test]
fn without_phases_a_pause_ends_a_gesture(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.wait(1_000);
    pad.over("code");
    let (chat, block) = (pad.chat(), pad.block("code"));
    pad.glide(&[(-3., 0.), (-14., 2.)]);
    pad.wait(50);
    pad.glide(&[(-1., 2.), (-5., 1.)]);
    assert!(pad.chat() == chat && near(pad.block("code"), block - 23.), "slow fingers are one gesture");
    pad.wait(300);
    pad.glide(&[(0., 3.), (-1., 11.)]);
    assert!(near(pad.chat(), chat + 14.) && near(pad.block("code"), block - 23.), "after a pause, a new one");
}

#[gpui::test]
fn a_block_with_nothing_to_scroll_catches_nothing(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    pad.over(NARROW);
    let (chat, block) = (pad.chat(), pad.block(NARROW));
    pad.swipe(&[(-3., 1.), (-14., 3.), (-6., 2.)]);
    pad.glide(&[(-4., 1.)]);
    assert!(near(pad.chat(), chat + 7.), "the chat takes what's up and down, as over words");
    assert_eq!(pad.block(NARROW), block);
}

#[gpui::test]
fn a_mouse_wheel_works_as_ever(cx: &mut TestAppContext) {
    let mut pad = chat(cx);
    for name in WIDE {
        pad.over(name);
        let (chat, block) = (pad.chat(), pad.block(name));
        pad.send(ScrollDelta::Lines(point(0., 1.)), TouchPhase::Moved);
        assert!(pad.chat() > chat + 10. && pad.block(name) == block, "{name}: the wheel scrolls the chat");
        pad.send(ScrollDelta::Lines(point(0., -1.)), TouchPhase::Moved);
        assert!(near(pad.chat(), chat));
        // (With Shift the system, or gpui, sends the wheel sideways.)
        pad.send(ScrollDelta::Lines(point(-2., 0.)), TouchPhase::Moved);
        assert!(near(pad.chat(), chat) && pad.block(name) < block - 10., "{name}: with Shift the block");
        // Between two turns of the wheel, a swipe.
        let block = pad.block(name);
        pad.swipe(&[(4., 1.), (9., 2.)]);
        assert!(near(pad.chat(), chat) && near(pad.block(name), block + 13.), "{name}: and a swipe after it");
    }
}

/// A row of chips over a list, in a page that scrolls.
struct Chips {
    row: ScrollHandle,
    page: ScrollHandle,
}

impl Render for Chips {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let row = div().id("chips").flex().w_full().children((0..9).map(|_| div().flex_none().size(px(80.)))).sideways().track_scroll(&self.row).with_wheel();
        div().id("page").size_full().overflow_y_scroll().track_scroll(&self.page).child(div().child(row).child(div().h(px(2_000.))))
    }
}

#[gpui::test]
fn a_row_of_chips_moves_with_a_plain_wheel_but_not_with_a_swipe_down(cx: &mut TestAppContext) {
    let (row, page) = (ScrollHandle::new(), ScrollHandle::new());
    let (theirs, their_page) = (row.clone(), page.clone());
    let (_, cx) = cx.add_window_view(move |_, _| Chips { row: theirs, page: their_page });
    cx.simulate_resize(size(px(400.), px(300.)));
    cx.run_until_parked();
    let mut pad = Trackpad { cx, selection: SelectionState::new(), at: point(px(100.), px(40.)) };
    pad.send(ScrollDelta::Lines(point(0., -1.)), TouchPhase::Moved);
    let (x, y) = (row.offset().x, page.offset().y);
    assert!(x < px(0.) && y < px(0.), "as gpui has it: {x:?} {y:?}");
    pad.swipe(&[(0., 1.), (0., 9.)]);
    assert_eq!((row.offset().x, page.offset().y), (x, (y + px(10.)).min(px(0.))));
    let y = page.offset().y;
    pad.swipe(&[(-2., 0.), (-11., 3.), (-7., 4.)]);
    assert_eq!((row.offset().x, page.offset().y), (x - px(20.), y));
}
