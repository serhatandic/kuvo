//! Find, and going to a message, far back in a long conversation: its computer says where the words
//! are, and only what's round one of them is read, on from there both ways. Followed live, as the
//! app follows it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// Counts what's held, for the numbers by hand.
struct Counted;
static HELD: AtomicIsize = AtomicIsize::new(0);

// SAFETY: all of it is the system's own, only counted.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: as the caller promises.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: as the caller promises.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

const NOW: f64 = 1_800_000_000_000.0;
const SESSION: &str = "ses_lighthouse";
/// A bot's own chat.
const BOT: &str = "ses_mira";
/// The rows it has, four to a turn.
const ROWS: usize = 4000;
/// How many of its messages say "lantern", evenly apart: some in words, some in what a step printed.
const LANTERNS: usize = 21;

fn id(row: usize) -> String {
    format!("msg_{row:05}")
}

fn long() -> Vec<Value> {
    let mut rows: Vec<Value> = (0..ROWS).map(|row| {
        let time = json!({ "created": NOW - (ROWS - row) as f64 * 1000.0, "completed": NOW - (ROWS - row) as f64 * 1000.0 + 500.0 });
        match row % 4 {
            0 => {
                let words = if row == 0 { "Zanzibar is where this began.".to_owned() } else { format!("Go on with part {row}.") };
                json!({ "type": "user", "id": id(row), "time": time, "text": words, "metadata": { "kuvo": { "person": true, "parts": { "words": words } } } })
            }
            1 => json!({ "type": "assistant", "id": id(row), "time": time, "finish": "tool-calls", "content": [
                { "type": "tool", "id": format!("call_{row}"), "name": "shell", "state": { "status": "completed", "input": { "command": "ls" }, "content": [{ "type": "text", "text": format!("file {row}") }] } }
            ] }),
            2 => json!({ "type": "assistant", "id": id(row), "time": time, "finish": "stop", "content": [{ "type": "text", "text": format!("Part {row} is done.\n\nIt went well.") }] }),
            _ => json!({ "type": "idle", "id": id(row), "time": time, "outcome": "succeeded" }),
        }
    }).collect();
    for row in lanterns() {
        if row % 4 == 2 {
            rows[row]["content"][0]["text"] = json!(format!("Part {row}: the **lan**tern is lit."));
        } else {
            rows[row]["content"][0]["state"]["content"][0]["text"] = json!(format!("file {row}\nLÁNTERN"));
        }
    }
    rows
}

/// The rows that say "lantern", oldest first.
fn lanterns() -> Vec<usize> {
    (0..LANTERNS).map(|n| (n * (ROWS / LANTERNS) + 100) / 4 * 4 + if n % 3 == 1 { 1 } else { 2 }).collect()
}

struct Shown<'a> {
    view: Entity<ConversationView>,
    stand_in: StandIn,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, before: impl FnOnce(&StandIn)) -> Shown<'_> {
    open_with(cx, long(), before)
}

fn open_with(cx: &mut TestAppContext, rows: Vec<Value>, before: impl FnOnce(&StandIn)) -> Shown<'_> {
    open_in(cx, SESSION, rows, before)
}

fn open_in<'a>(cx: &'a mut TestAppContext, session: &'static str, rows: Vec<Value>, before: impl FnOnce(&StandIn)) -> Shown<'a> {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.hold_messages(session, rows);
    before(&stand_in);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| if session == BOT {
        workspace.show_area(Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", BOT, None, window, cx);
    } else {
        workspace.open_session(session, window, cx);
    });
    let shown = |workspace: &Workspace| if session == BOT { workspace.bot_chat().map(|chat| chat.1.clone()) } else { workspace.conversation().cloned() };
    until(cx, "it opens", |cx| workspace.read_with(cx, |workspace, _| shown(workspace).is_some()));
    let view = workspace.read_with(cx, |workspace, _| shown(workspace).unwrap());
    until(cx, "it's read", |cx| view.read_with(cx, |view, _| !view.entries().is_empty()));
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
    cx.run_until_parked();
    Shown { view, stand_in, cx }
}

/// Until `done`: what the follow and the reads beside it hand on, from their own threads.
fn until(cx: &mut VisualTestContext, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(std::time::Instant::now() < end, "never came: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Shown<'_> {
    fn says(&mut self, count: &'static str) {
        until(self.cx, count, |cx| cx.debug_bounds(count).is_some());
    }

    fn keys(&mut self) -> Vec<String> {
        self.view.read_with(self.cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect())
    }

    /// Whether the row message `row` is in is in view, clear of what's over the conversation.
    fn sees(&mut self, row: usize) -> bool {
        let id = id(row);
        self.view.read_with(self.cx, |view, _| {
            let mut list = view.list().in_view();
            if view.list().is_following() {
                list.start = list.start.saturating_sub(2);
            }
            view.entries()[list].iter().any(|entry| match entry {
                Entry::Words { step, .. } => step.id == id,
                entry => entry.key() == id,
            })
        })
    }

    fn goes_to(&mut self, row: usize) {
        let what = format!("row {row} in view");
        for _ in 0..3000 {
            self.cx.executor().advance_clock(Duration::from_millis(20));
            self.cx.run_until_parked();
            if self.sees(row) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("never came: {what}; {:?}", self.keys().iter().take(3).collect::<Vec<_>>());
    }

    /// Nothing that comes after it's gone to moves it out of view.
    fn stays_at(&mut self, row: usize) {
        for _ in 0..50 {
            until(self.cx, "a moment", |_| true);
            assert!(self.sees(row), "row {row} went out of view");
        }
    }

    /// Presses `key`, and nothing after it's done yet.
    fn key(&mut self, key: &str) {
        self.cx.update(|window, cx| window.dispatch_keystroke(gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap(), cx));
    }

    /// The words in the middle of the view, and how high they are.
    fn place(&mut self) -> Option<(kuvo_ui::selection::Spot, gpui::Pixels)> {
        self.view.read_with(self.cx, |view, _| {
            let bounds = view.list().list_state().viewport_bounds();
            let spot = view.selection().spot_at(gpui::point(bounds.center().x, bounds.center().y - view.list().bottom_inset() / 2.))?;
            let at = view.selection().point_for(&spot.unit, spot.offset)?;
            Some((spot, at.y))
        })
    }

    /// Goes to a message that isn't here yet: the place it was at stays until the new one is drawn,
    /// and nothing else shows on the way or after.
    fn goes_in_one_step(&mut self, row: usize, go: impl FnOnce(&mut Self)) {
        assert!(!self.keys().iter().any(|key| *key == id(row)), "row {row} isn't read yet");
        let mut places = vec![self.place()];
        go(self);
        let mut settled = 0;
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while settled < 60 {
            assert!(std::time::Instant::now() < end, "never came: row {row}");
            self.cx.executor().advance_clock(Duration::from_millis(20));
            self.cx.update(|window, cx| window.simulate_next_frame(cx));
            // One task at a time, so nothing drawn on the way goes unseen.
            loop {
                let more = self.cx.executor().tick();
                let place = self.place();
                if places.last() != Some(&place) {
                    places.push(place);
                }
                if !more {
                    break;
                }
            }
            settled = if self.sees(row) { settled + 1 } else { 0 };
            // (Its computer answers from a thread of its own.)
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(places.len(), 2, "row {row} by way of other places: {places:#?}");
    }

    /// The reads of its page route.
    fn reads(&self) -> usize {
        self.stand_in.seen_at("GET", &format!("kuvo/agents/api/session/{SESSION}/message")).len()
    }

    fn scroll(&mut self, by: f32) {
        self.view.read_with(self.cx, |view, _| view.list().scroll_by(px(by)));
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    fn is_back(&mut self) -> bool {
        self.view.read_with(self.cx, |view, _| view.is_back())
    }
}

#[gpui::test]
fn find_goes_to_any_match_of_a_long_conversation_without_reading_whats_between(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    let rows = lanterns();
    let before = it.reads();
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    // Back one at a time, each with only what's round it.
    it.cx.simulate_keystrokes("enter");
    it.says("find-20-of-21");
    it.goes_to(rows[19]);
    it.cx.simulate_keystrokes("enter");
    it.goes_to(rows[18]);
    it.cx.simulate_keystrokes("shift-enter");
    it.says("find-20-of-21");
    it.goes_to(rows[19]);
    // Round at both ends.
    it.cx.simulate_keystrokes("shift-enter shift-enter");
    it.says("find-1-of-21");
    it.goes_to(rows[0]);
    it.cx.simulate_keystrokes("enter");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    let reads = it.reads() - before;
    assert!(reads < 40, "{reads} reads: a conversation this long is {} pages", ROWS / 100);
    assert!(it.keys().len() < 700, "only what's near is kept: {} rows", it.keys().len());
}

// Everything a bot wrote is a message of its own there, also what it said between two steps; what its
// steps printed isn't shown, so it's not found either.
#[gpui::test]
fn a_bots_words_along_the_way_are_gone_to_in_its_chat(cx: &mut TestAppContext) {
    let mut rows = long();
    for row in (1..ROWS).step_by(4) {
        let says = if lanterns().contains(&row) { format!("On to {row}, by the light of a lantern.") } else { format!("On to {row}.") };
        rows[row]["content"].as_array_mut().unwrap().insert(0, json!({ "type": "text", "text": says }));
        if row % 100 == 1 {
            rows[row]["content"][1]["state"]["content"][0]["text"] = json!("lantern");
        }
    }
    let mut it = open_in(cx, BOT, rows, |_| {});
    let rows = lanterns();
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    it.cx.simulate_keystrokes("enter");
    it.says("find-20-of-21");
    assert_eq!(rows[19] % 4, 1, "said between two steps");
    it.goes_to(rows[19]);
    it.stays_at(rows[19]);
    it.cx.simulate_keystrokes("shift-enter shift-enter");
    it.says("find-1-of-21");
    it.goes_to(rows[0]);
    it.cx.simulate_keystrokes("shift-enter");
    it.says("find-2-of-21");
    it.goes_to(rows[1]);
    it.stays_at(rows[1]);
}

#[gpui::test]
fn whats_not_read_yet_is_shown_in_one_step_once_it_is(cx: &mut TestAppContext) {
    let (mut all, rows) = (long(), lanterns());
    // Each far taller than the view, with the word in the middle of it.
    let tall = |join: &str| (0..160).map(|n| if n == 80 { "By the lantern.".to_owned() } else { format!("Line {n}.") }).collect::<Vec<_>>().join(join);
    for &row in &rows[17..20] {
        if row % 4 == 2 {
            all[row]["content"][0]["text"] = json!(tall("\n\n"));
        } else {
            all[row]["content"][0]["state"]["content"][0]["text"] = json!(tall("\n"));
        }
    }
    let mut it = open_with(cx, all, |_| {});
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    it.stays_at(rows[20]);
    // In what a step printed (folded, in its turn's), then in words.
    for row in [rows[19], rows[18], rows[17]] {
        it.goes_in_one_step(row, |it| it.key("enter"));
    }
    it.goes_in_one_step(rows[18], |it| it.key("shift-enter"));
    it.cx.simulate_keystrokes("escape");
    it.cx.run_until_parked();
    // From Search, or a link.
    it.goes_in_one_step(1200, |it| it.view.update(it.cx, |view, cx| view.reveal_message(&id(1200), cx)));
}

#[gpui::test]
fn words_only_in_the_first_message_are_shown_at_the_start_and_read_on_from(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.cx.simulate_keystrokes("secondary-f z a n z i b a r");
    it.says("find-1-of-1");
    it.goes_to(0);
    let keys = it.keys();
    assert_eq!(keys[0], id(0), "as scrolled all the way up: nothing before it");
    // Reading on from there, page after page, nothing left out and nothing moving.
    let mut last = 0;
    for _ in 0..400 {
        it.scroll(400.);
        until(it.cx, "what's next", |_| true);
        let keys = it.keys();
        let shown: Vec<usize> = keys.iter().filter_map(|key| key.strip_prefix("msg_")?.parse().ok()).filter(|row| row % 2 == 0).collect();
        assert!(shown.windows(2).all(|two| two[1] - two[0] == 2), "left out: {shown:?}");
        last = *shown.last().unwrap();
        if last > 1200 {
            break;
        }
    }
    assert!(last > 1200, "read on to {last}");
    assert!(it.keys().len() < 900, "what's far behind goes: {} rows", it.keys().len());
    // Back up to the start again.
    for _ in 0..600 {
        if it.keys()[0] == id(0) {
            break;
        }
        it.scroll(-400.);
        until(it.cx, "what's before", |_| true);
    }
    assert_eq!(it.keys()[0], id(0));
}

#[gpui::test]
fn the_newest_goes_on_coming_and_is_one_press_away(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(1200), cx));
    it.goes_to(1200);
    assert!(it.is_back());
    let shown = it.keys();
    it.stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_new", "time": { "created": NOW }, "text": "One more thing", "metadata": { "kuvo": { "person": true, "parts": { "words": "One more thing" } } } }));
    assert!(!it.view.read_with(it.cx, |view, _| view.list().has_unseen()), "nothing's new yet");
    it.stand_in.emit("session.message.updated", json!({ "sessionID": SESSION }));
    let view = it.view.clone();
    until(it.cx, "that there's more", |cx| view.read_with(cx, |view, _| view.list().has_unseen()));
    assert_eq!(it.keys(), shown, "what's read stays as it is");
    it.goes_to(1200);
    let jump = it.cx.debug_bounds("jump-to-latest").expect("the way to the newest");
    it.cx.simulate_click(jump.center(), gpui::Modifiers::default());
    it.cx.run_until_parked();
    assert!(!it.is_back());
    assert_eq!(it.keys().last().map(String::as_str), Some("msg_new"));
    assert!(it.view.read_with(it.cx, |view, _| view.list().is_following()));
}

#[gpui::test]
fn esc_goes_back_to_where_it_was_being_read(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(2000), cx));
    it.goes_to(2000);
    it.cx.simulate_keystrokes("secondary-f z a n z i b a r");
    it.goes_to(0);
    it.cx.simulate_keystrokes("escape");
    it.goes_to(2000);
    // From its latest, back to that.
    it.view.update(it.cx, |view, _| view.list().jump_to_latest());
    it.cx.update(|window, _| window.refresh());
    it.cx.run_until_parked();
    it.cx.simulate_keystrokes("secondary-f z a n z i b a r");
    it.goes_to(0);
    it.cx.simulate_keystrokes("escape");
    it.cx.run_until_parked();
    assert!(!it.is_back() && it.view.read_with(it.cx, |view, _| view.list().is_following()));
}

#[gpui::test]
fn reading_on_down_to_the_newest_goes_on_following_it(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(ROWS - 400), cx));
    it.goes_to(ROWS - 400);
    for _ in 0..400 {
        if !it.is_back() && it.view.read_with(it.cx, |view, _| view.list().is_following()) {
            break;
        }
        it.scroll(500.);
        until(it.cx, "what's next", |_| true);
    }
    assert!(!it.is_back());
    assert_eq!(it.keys().last().map(String::as_str), Some(id(ROWS - 2).as_str()));
}

#[gpui::test]
fn no_words_and_a_computer_from_before(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.cx.simulate_keystrokes("secondary-f q u a g m i r e");
    it.says("find-0-of-0");
    assert!(!it.is_back());
    it.cx.simulate_keystrokes("escape");

    // One that can't look: what's loaded is looked through, and a message is still gone to.
    it.stand_in.before_find();
    it.cx.simulate_keystrokes("secondary-f p a r t space 3 9 8 2");
    it.says("find-1-of-1");
    it.cx.simulate_keystrokes("escape");
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(1200), cx));
    it.goes_to(1200);
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(ROWS - 2), cx));
    it.goes_to(ROWS - 2);
}

#[gpui::test]
fn one_letter_everywhere_goes_round_past_what_one_answer_names(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    // ("done" is in the last words of each of its 1,000 turns but those that say "lantern".)
    let count = ROWS / 4 - lanterns().iter().filter(|row| *row % 4 == 2).count();
    it.cx.simulate_keystrokes("secondary-f i s space d o n e");
    let newest: &'static str = format!("find-{count}-of-{count}").leak();
    it.says(newest);
    it.goes_to(ROWS - 2);
    it.cx.simulate_keystrokes("shift-enter");
    it.says(format!("find-1-of-{count}").leak());
    it.goes_to(2);
    it.cx.simulate_keystrokes("shift-enter");
    it.says(format!("find-2-of-{count}").leak());
    it.goes_to(6);
    it.cx.simulate_keystrokes("enter enter");
    it.says(newest);
    it.goes_to(ROWS - 2);
}

#[gpui::test]
fn whats_being_written_is_counted_as_it_comes(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    let rows = lanterns();
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    let writes = |text: &str| json!({ "type": "assistant", "id": "msg_new", "time": { "created": NOW }, "content": [{ "type": "text", "text": text }] });
    it.stand_in.add_message(SESSION, writes("Another lantern"));
    it.stand_in.emit("session.message.updated", json!({ "sessionID": SESSION }));
    it.says("find-21-of-22");
    it.stand_in.replace_message(SESSION, writes("Another lantern, and a **lantern**"));
    it.stand_in.emit("session.message.updated", json!({ "sessionID": SESSION }));
    it.says("find-21-of-23");
    assert!(it.sees(rows[20]), "what's looked at stays");
}

#[gpui::test]
fn its_computer_falls_asleep_and_wakes_while_words_are_gone_to(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    let rows = lanterns();
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-21-of-21");
    it.goes_to(rows[20]);
    it.stand_in.set_down(true);
    it.cx.simulate_keystrokes("enter");
    it.says("find-20-of-21");
    until(it.cx, "that it couldn't", |cx| { cx.update(|window, _| window.refresh()); cx.debug_bounds("find-cant-show").is_some() });
    assert!(it.sees(rows[20]), "what's here stays");
    it.stand_in.set_down(false);
    it.cx.simulate_keystrokes("enter");
    it.says("find-19-of-21");
    it.goes_to(rows[18]);
}

#[gpui::test]
fn opened_again_its_read_on_from_where_it_was_far_back(cx: &mut TestAppContext) {
    let mut it = open(cx, |_| {});
    it.view.update(it.cx, |view, cx| view.reveal_message(&id(1200), cx));
    it.goes_to(1200);
    let at = it.view.read_with(it.cx, |view, _| view.read_at()).expect("where it's read");
    it.view.update(it.cx, |view, _| view.list().jump_to_latest());
    it.cx.update(|window, _| window.refresh());
    it.cx.run_until_parked();
    assert!(!it.is_back());
    it.view.update(it.cx, |view, cx| view.read_from(&at, cx));
    it.goes_to(1200);
    assert!(it.is_back());
}

/// A conversation with a finished command whose output its computer keeps until it's asked for.
fn kept_there() -> Vec<Value> {
    let time = |at: f64| json!({ "created": NOW - at, "completed": NOW - at + 500.0 });
    vec![
        json!({ "type": "user", "id": "msg_ask", "time": time(5000.0), "text": "Build it.", "metadata": { "kuvo": { "person": true, "parts": { "words": "Build it." } } } }),
        json!({ "type": "assistant", "id": "msg_did", "time": time(4000.0), "finish": "tool-calls", "content": [
            { "type": "tool", "id": "call_build", "name": "shell", "state": { "status": "completed", "input": { "command": "make lighthouse" }, "content": [], "metadata": { "exit": 0, "outputDeferred": true } } }
        ] }),
        json!({ "type": "assistant", "id": "msg_done", "time": time(3000.0), "finish": "stop", "content": [{ "type": "text", "text": "It’s built." }] }),
        json!({ "type": "idle", "id": "msg_end", "time": time(2000.0), "outcome": "succeeded" }),
    ]
}

impl Shown<'_> {
    /// Until the command's output was asked for.
    fn asks_for_output(&mut self) {
        let stand_in = self.stand_in.clone();
        until(self.cx, "its output asked for", |_| stand_in.seen_at("GET", "kuvo/agents/api/event").iter().any(|seen| seen.path.contains("call=call_build")));
    }

    fn shows(&mut self, words: &'static str) {
        let view = self.view.clone();
        until(self.cx, words, |cx| view.read_with(cx, |view, _| view.units().iter().flat_map(|(_, units)| units).any(|unit| unit.text.contains(words))));
    }
}

/// Find opens the command its match is in as you would: from the first frame it's open, it says its
/// output is on its way, never that there's none.
#[gpui::test]
fn a_command_find_opens_says_its_output_is_coming(cx: &mut TestAppContext) {
    let mut it = open_with(cx, kept_there(), |_| {});
    for key in ["secondary-f", "l", "i", "g", "h"] {
        it.key(key);
        for _ in 0..200 {
            let more = it.cx.executor().tick();
            let shown: Vec<String> = it.view.read_with(it.cx, |view, _| view.units()).into_iter().flat_map(|(_, units)| units).map(|unit| unit.text).collect();
            if shown.iter().any(|text| text.contains("$ make lighthouse")) {
                assert!(shown.iter().any(|text| text.contains("Loading output…")), "{shown:?}");
            }
            if !more {
                break;
            }
        }
    }
    it.says("find-1-of-1");
    it.asks_for_output();
    it.stand_in.print_output("the lantern is lit", true);
    it.shows("the lantern is lit");
}

/// What comes into view while Find is open is found too: a command's output, as it comes.
#[gpui::test]
fn find_finds_output_that_comes_while_its_open(cx: &mut TestAppContext) {
    let mut it = open_with(cx, kept_there(), |_| {});
    it.view.update(it.cx, |view, cx| view.open_step("msg_did", 0, cx));
    it.asks_for_output();
    it.cx.simulate_keystrokes("secondary-f l a n t e r n");
    it.says("find-0-of-0");
    it.stand_in.print_output("one lantern", false);
    it.says("find-1-of-1");
    it.stand_in.print_output("one lantern\ntwo lanterns", true);
    it.shows("two lanterns");
    it.says("find-2-of-2");
}

/// By hand: how long it takes and what it keeps on a conversation as long as one gets.
///   cargo test --release -p kuvo --test find_far -- --ignored --nocapture numbers
#[gpui::test]
#[ignore = "numbers, by hand"]
fn numbers_of_93_000_rows(cx: &mut TestAppContext) {
    const LONG: usize = 93_000;
    let printed = "the build log says that each file was read and written again\n".repeat(70);
    let rows: Vec<Value> = long().into_iter().cycle().take(LONG).enumerate().map(|(row, mut message)| {
        message["id"] = json!(id(row));
        message["time"] = json!({ "created": NOW - (LONG - row) as f64 * 1000.0, "completed": NOW - (LONG - row) as f64 * 1000.0 + 500.0 });
        if row % 4 == 1 {
            message["content"][0]["state"]["content"][0]["text"] = json!(printed);
        }
        if row >= ROWS && row % ROWS == 0 {
            message["text"] = json!("Go on.");
            message["metadata"]["kuvo"]["parts"]["words"] = json!("Go on.");
        }
        message
    }).collect();
    let memory = || HELD.load(Ordering::Relaxed) as f64 / 1024.0 / 1024.0;
    let mut it = open_with(cx, rows, |_| {});
    let frames = |it: &mut Shown<'_>, what: &str| {
        let mut each: Vec<f64> = (0..60).map(|n| {
            let at = std::time::Instant::now();
            it.scroll(if n < 30 { -60. } else { 60. });
            at.elapsed().as_secs_f64() * 1000.0
        }).collect();
        each.sort_by(f64::total_cmp);
        eprintln!("{what}: a scrolled picture {:.1} ms, the slowest {:.1} ms", each[30], each[59]);
    };
    frames(&mut it, "at the newest");
    let before = memory();
    it.cx.simulate_keystrokes("secondary-f z a n z i b a");
    let at = std::time::Instant::now();
    it.cx.simulate_keystrokes("r");
    it.goes_to(0);
    eprintln!("the first message shown after {:?}", at.elapsed());
    frames(&mut it, "at the first message");
    it.cx.simulate_keystrokes("escape");
    for row in (1..12).map(|n| n * 8000) {
        let at = std::time::Instant::now();
        it.view.update(it.cx, |view, cx| view.reveal_message(&id(row), cx));
        it.goes_to(row);
        eprintln!("row {row} shown after {:?}, {} rows kept", at.elapsed(), it.keys().len());
    }
    frames(&mut it, "at row 88,000");
    let mut slowest = Duration::ZERO;
    for key in "a few words typed while so far back".split("").filter(|key| !key.is_empty()) {
        let at = std::time::Instant::now();
        it.cx.simulate_input(key);
        slowest = slowest.max(at.elapsed());
    }
    eprintln!("the slowest letter typed {slowest:?}");
    eprintln!("memory: {:.0} MB more ({before:.0} before)", memory() - before);
}
