//! The bots drawn live, as someone sees them, against the stand-in box (nothing real is reached):
//! each in the state its box says, a change played while it's on screen, nothing scheduled
//! between an idle bot's one-shots or with Reduce Motion on, Done until its conversation is seen
//! (the box told, for every client), nothing replayed on a later copy or a reconnect, and the
//! box followed live. Clicks go through
//! the window as AppKit hands them on; time is the test clock's, frames are delivered by hand.

use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::bot::State;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

mod support;
use support::until;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.update(|window, _| window.activate_window());
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The state `bot` is drawn in now.
fn drawn(cx: &mut VisualTestContext, bot: &str) -> Option<State> {
    cx.update(|_, cx| kuvo::bot_face::faces(cx).borrow().shown(bot))
}

/// What the box says of `bot` now, read again as Bots would on its next line.
fn box_says(stand_in: &StandIn, workspace: &Entity<Workspace>, cx: &mut VisualTestContext, bot: &str, now: serde_json::Value) {
    stand_in.set_bot_now(bot, now);
    let view = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).expect("Bots");
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
}

/// Bot frames drawn so far.
fn frames(cx: &mut VisualTestContext) -> u64 {
    cx.update(|_, cx| kuvo::bot_face::faces(cx).borrow().frames)
}

/// `seconds` of the test clock at 60 Hz, each frame delivered: how many ticks drew bots, and the
/// longest run of ticks that drew none.
fn run_for(cx: &mut VisualTestContext, seconds: f32) -> (usize, usize) {
    let (mut drew, mut gap, mut longest) = (0, 0, 0);
    for _ in 0..(seconds * 60.).round() as usize {
        let before = frames(cx);
        cx.executor().advance_clock(Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        if frames(cx) > before {
            drew += 1;
            longest = longest.max(gap);
            gap = 0;
        } else {
            gap += 1;
        }
    }
    (drew, longest.max(gap))
}

fn idle(since: f64) -> serde_json::Value {
    json!({ "working": 0, "asking": 0, "state": "idle", "since": since })
}

/// Each bot is drawn in the state its box says, with no spinner or badge beside it (the bot says
/// it); a change the box says while it's on screen plays at once.
#[gpui::test]
fn a_bot_is_drawn_as_its_box_says_and_a_change_plays_on_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(drawn(cx, "bot_mira"), Some(State::NeedsYou), "at work and waiting on you: needs you, the box's precedence");
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done));
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle));
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        assert!(bounds(cx, &format!("bot-asking-{bot}")).is_none() && bounds(cx, &format!("bot-working-{bot}")).is_none(), "{bot}: no spinner or badge");
    }
    // A bot on a computer that's away is offline; one whose computer isn't known, idle.
    assert_eq!(drawn(cx, "bot_scout"), Some(State::Offline));
    assert_eq!(drawn(cx, "bot_wren"), Some(State::Idle));
    run_for(cx, 3.);

    box_says(&stand_in, &workspace, cx, "bot_release", json!({ "working": 1, "asking": 0, "thinking": 1, "state": "thinking", "since": NOW }));
    assert_eq!(drawn(cx, "bot_release"), Some(State::Thinking));
    let (drew, _) = run_for(cx, 1.5);
    assert!(drew > 10, "the change plays: its blink, the symbol coming in ({drew} frames)");
    let face = pose(cx, "bot_release");
    assert!(face.glyph_amt == 0. && face.gy < -0.15 && face.lean > 0.05, "it looks up from its work, its face kept");

    // Up close, on its page, the same bot shows the dots, while its row stays calm.
    click(cx, "bot-bot_release");
    click(cx, "bot-chat-settings");
    let symbol = cx.update(|_, cx| kuvo::bot_face::pose_of("bot_release", 64., cx)).expect("its large copy");
    assert!(symbol.glyph_amt > 0.9, "the dots");
    assert_eq!(pose(cx, "bot_release").glyph_amt, 0.);
}

/// The pose of `bot`'s copies in lists, as last drawn.
fn pose(cx: &mut VisualTestContext, bot: &str) -> kuvo_ui::bot::Pose {
    cx.update(|_, cx| kuvo::bot_face::pose_of(bot, 40., cx)).unwrap_or_else(|| panic!("{bot} isn't drawn in a list"))
}

fn point_at(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_mouse_move(at.center(), None, Modifiers::default());
    cx.run_until_parked();
}

/// The furthest `bot`'s eyes go round its head, while `seconds` pass.
fn furthest_turn(cx: &mut VisualTestContext, bot: &str, seconds: f32) -> f32 {
    let mut turn = 0f32;
    for _ in 0..(seconds * 60.) as usize {
        run_for(cx, 1. / 60.);
        turn = turn.max(pose(cx, bot).turn.abs());
    }
    turn
}

/// Pointing at a bot's row wakes its face: a bot at work sends its eyes round at once, and is calm
/// again after. Sweeping past wakes no one, and neither does pointing with Reduce Motion on.
#[gpui::test]
fn pointing_at_a_row_wakes_its_bot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
    }
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(furthest_turn(cx, "bot_release", 10.) < 0.1, "calm: its eyes never go round");

    // Down the list, 50 ms a row.
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        point_at(cx, &format!("bot-{bot}"));
        run_for(cx, 0.05);
    }
    cx.simulate_mouse_move(gpui::point(px(900.), px(500.)), None, Modifiers::default());
    assert!(furthest_turn(cx, "bot_inbox", 1.) < 0.1 && pose(cx, "bot_docs").turn.abs() < 0.1, "swept past, no one wakes");

    // The row's words, not only its face.
    let row = bounds(cx, "bot-bot_release").unwrap();
    cx.simulate_mouse_move(gpui::point(row.right() - px(30.), row.center().y), None, Modifiers::default());
    assert!(furthest_turn(cx, "bot_release", 1.) > 3., "pointed at, it wakes");
    assert!(pose(cx, "bot_inbox").turn.abs() < 0.1, "only that one");
    cx.simulate_mouse_move(gpui::point(px(900.), px(500.)), None, Modifiers::default());
    run_for(cx, 4.);
    assert!(furthest_turn(cx, "bot_release", 10.) < 0.1, "left alone, it's calm again");

    // Gone from under the pointer, it rests too.
    point_at(cx, "bot-bot_release");
    run_for(cx, 0.3);
    cx.dispatch_action(kuvo::area::ShowSessions);
    run_for(cx, 0.5);
    cx.simulate_mouse_move(gpui::point(px(900.), px(500.)), None, Modifiers::default());
    cx.dispatch_action(kuvo::area::ShowBots);
    cx.simulate_mouse_move(gpui::point(px(900.), px(500.)), None, Modifiers::default());
    run_for(cx, 4.);
    assert!(furthest_turn(cx, "bot_release", 10.) < 0.1);

    cx.update(|_, cx| cx.set_reduce_motion(true));
    run_for(cx, 0.1);
    let still = pose(cx, "bot_release");
    point_at(cx, "bot-bot_release");
    assert!(furthest_turn(cx, "bot_release", 2.) == 0. && pose(cx, "bot_release").lean == still.lean, "Reduce Motion: nothing");
}

/// The keyboard's focus wakes a bot in the compact sidebar as the pointer does.
#[gpui::test]
fn the_keyboards_focus_wakes_a_bot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_release", json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    let edge = bounds(cx, "sidebar-edge").unwrap().center();
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(edge - gpui::point(px(210.), px(0.)), gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(edge - gpui::point(px(210.), px(0.)), gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "bot-avatar-bot:bot_release").is_some());
    cx.simulate_mouse_move(gpui::point(px(900.), px(500.)), None, Modifiers::default());
    assert!(furthest_turn(cx, "bot_release", 2.) < 0.1);
    workspace.update_in(cx, |workspace, window, cx| window.focus(workspace.list_focus(), cx));
    let woke = (0..40).any(|_| {
        cx.simulate_keystrokes("down");
        furthest_turn(cx, "bot_release", 0.6) > 1.
    });
    assert!(woke, "focused, it wakes");
    cx.simulate_keystrokes("up");
    run_for(cx, 4.);
    assert!(furthest_turn(cx, "bot_release", 12.) < 0.1, "and rests as the focus moves on");
}

/// The furthest `bot`'s small copies lean, rise and turn in `seconds`.
fn furthest(cx: &mut VisualTestContext, bot: &str, seconds: f32) -> (f32, f32, f32) {
    let (mut lean, mut rise, mut turn) = (0f32, 0f32, 0f32);
    for _ in 0..(seconds * 60.) as usize {
        run_for(cx, 1. / 60.);
        let pose = pose(cx, bot);
        (lean, rise, turn) = (lean.max(pose.lean.abs()), rise.max(-(pose.y + 1. - pose.sy)), turn.max(pose.turn.abs()));
    }
    (lean, rise, turn)
}

/// A bot that asks you something tilts its head once and then looks at you, still but for its lids:
/// curious at a question, unsure at what wants your OK. One that has asked already as it's first drawn
/// stands so.
#[gpui::test]
fn a_bot_that_asks_you_tilts_its_head_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let asking = |ok: bool| if ok { json!({ "asking": 1, "asksOk": true, "state": "needsYou", "since": NOW }) } else { json!({ "asking": 1, "state": "needsYou", "since": NOW }) };
    stand_in.set_bot_now("bot_mira", asking(false));
    stand_in.set_bot_now("bot_inbox", idle(NOW));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    run_for(cx, 0.1);
    let mira = pose(cx, "bot_mira");
    assert!(mira.lean.abs() < 0.01 && mira.tall[0] > mira.tall[1] * 1.5, "drawn while it waits: one eye wide, no tilt");
    assert!(furthest(cx, "bot_mira", 3.).0 < 0.01);

    box_says(&stand_in, &workspace, cx, "bot_inbox", asking(true));
    assert!(furthest(cx, "bot_inbox", 1.5).0 > 0.15, "it tilts as it asks");
    let inbox = pose(cx, "bot_inbox");
    assert!(inbox.tall[0] < inbox.tall[1] * 0.6, "your OK: one eye narrowed");
    assert!(furthest(cx, "bot_inbox", 20.).0 < 0.01, "once");
    for bot in ["bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, asking(false));
    }
    box_says(&stand_in, &workspace, cx, "bot_inbox", asking(false));
    run_for(cx, 3.);
    let (drew, _) = run_for(cx, 60.);
    assert!(drew < 60 * 6, "only four faces' blinks in a minute: {drew} frames");

    box_says(&stand_in, &workspace, cx, "bot_inbox", idle(NOW));
    run_for(cx, 0.5);
    let answered = pose(cx, "bot_inbox");
    assert!((answered.tall[0] - answered.tall[1]).abs() < 0.01, "answered, it's its own face again");
}

/// What happens to a bot its row acts once: it smiles as it's done and hops after long work, shakes its
/// head as its steps fail again and again, stretches as a wake-up begins its turn; after an error it
/// looks worried until that's seen. What it did a while ago, and what you see at once, isn't told late.
#[gpui::test]
fn a_row_acts_what_happens_to_its_bot_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, idle(NOW));
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let bot = "bot_release";
    let working = json!({ "working": 1, "state": "working", "since": NOW });
    let done = |since: f64, long: bool| json!({ "finished": since, "state": "done", "since": since, "longWork": long });
    let says = |cx: &mut VisualTestContext, now: serde_json::Value| box_says(&stand_in, &workspace, cx, bot, now);

    says(cx, working.clone());
    run_for(cx, 1.);
    says(cx, done(NOW, false));
    let (_, rise, turn) = furthest(cx, bot, 0.8);
    assert!(rise > 0.03 && rise < 0.12 && turn < 0.1, "done: a small rise ({rise}, {turn})");
    assert!(pose(cx, bot).squint > 0.5, "and it smiles");
    assert!(furthest(cx, bot, 6.).1 < 0.12 && furthest(cx, bot, 6.).1 < 0.03, "once");

    says(cx, working.clone());
    run_for(cx, 1.);
    says(cx, done(NOW, true));
    // (Seen at once it's still done with what it does.)
    says(cx, idle(NOW));
    let (_, rise, turn) = furthest(cx, bot, 2.);
    assert!(rise > 0.15 && turn > 5., "after long work: a hop, once round ({rise}, {turn})");

    says(cx, working.clone());
    run_for(cx, 1.);
    says(cx, done(NOW - 60_000., true));
    assert!(furthest(cx, bot, 2.).2 < 0.3, "done a while ago: nothing");

    says(cx, working.clone());
    run_for(cx, 1.);
    says(cx, json!({ "working": 1, "state": "working", "since": NOW, "failing": true }));
    assert!(furthest(cx, bot, 1.2).2 > 0.2, "its steps fail: it shakes its head");
    run_for(cx, 1.);
    says(cx, working.clone());
    assert!(furthest(cx, bot, 1.).2 < 0.2, "one works again: nothing");

    says(cx, idle(NOW));
    run_for(cx, 1.);
    says(cx, json!({ "working": 1, "state": "working", "since": NOW, "waking": true }));
    let shut = (0..60).any(|_| { run_for(cx, 1. / 60.); pose(cx, bot).tall[0] < 0.3 });
    assert!(shut, "it wakes by itself: it stretches, its eyes shut");

    says(cx, json!({ "blocked": 1, "blockedBy": "error", "state": "blocked", "since": NOW }));
    run_for(cx, 30.);
    let worried = pose(cx, bot);
    assert!(worried.glyph_amt < 0.01 && worried.tilt[0] < -0.2 && worried.tall[0] < 0.6, "an error stopped it: it looks worried, for as long as that's so");
    let (drew, _) = run_for(cx, 60.);
    says(cx, idle(NOW));
    run_for(cx, 0.6);
    assert!(pose(cx, bot).tilt[0].abs() < 0.01 && pose(cx, bot).glyph_amt < 0.01, "seen: its own face");
    run_for(cx, 30.);
    let (rests, _) = run_for(cx, 60.);
    assert!(drew <= rests + 60, "worried it's as still as at rest, but for the others' blinks: {drew} frames, {rests} at rest");
}

/// A bot made while you look at the list peeks in; none does as the list is first read.
#[gpui::test]
fn a_new_bot_peeks_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(pose(cx, "bot_release").scale > 0.9);
    stand_in.add_bot("bot_new", "Nell", json!({ "color": "mint", "shape": "round", "face": "calm" }));
    box_says(&stand_in, &workspace, cx, "bot_release", idle(NOW));
    let first = pose(cx, "bot_new");
    assert!(first.x < -1. && first.open[0] < 0.1, "it's behind its edge at first ({}, {})", first.x, first.open[0]);
    run_for(cx, 3.);
    let there = pose(cx, "bot_new");
    assert!(there.x.abs() < 0.1 && there.open[0] > 0.8, "and there then");
}

/// Idle bots ask for frames only during their blinks and glances: seconds go by with nothing
/// drawn, and most of a minute draws nothing at all.
#[gpui::test]
fn idle_bots_draw_nothing_between_their_one_shots(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, idle(NOW - 3_600_000.));
    }
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    let (drew, longest) = run_for(cx, 60.);
    assert!(drew > 0, "they blink and glance");
    assert!(drew < 60 * 60 / 3, "frames only during one-shots: {drew} of 3600 ticks");
    assert!(longest >= 120, "two seconds or more with nothing drawn (longest: {longest} ticks)");
}

/// Whether any bot waits on a frame or a timer.
fn scheduled(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| kuvo::bot_face::faces(cx).borrow().scheduled())
}

/// Behind another window a bot with nothing to do ends what it's at and stands: no frame, no
/// timer. One at work goes on. As the window comes back they blink and glance again, each in its
/// own time, not all at once for what they missed.
#[gpui::test]
fn bots_at_rest_stand_while_their_window_is_behind_another(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let bots = ["bot_mira", "bot_inbox", "bot_release", "bot_docs"];
    for bot in bots {
        stand_in.set_bot_now(bot, idle(NOW - 3_600_000.));
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(run_for(cx, 60.).0 > 0, "in front they blink and glance");

    cx.deactivate_window();
    run_for(cx, 5.);
    assert_eq!(run_for(cx, 300.).0, 0, "behind another nothing is drawn");
    assert!(!scheduled(cx), "and nothing waits to be");

    box_says(&stand_in, &workspace, cx, "bot_release", json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
    assert!(run_for(cx, 10.).0 > 60, "what a bot starts meanwhile shows, and it goes on");
    box_says(&stand_in, &workspace, cx, "bot_release", idle(NOW));
    run_for(cx, 5.);
    assert_eq!(run_for(cx, 60.).0, 0, "until it's done");

    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let shut = |cx: &mut VisualTestContext| bots.iter().filter(|bot| pose(cx, bot).open.iter().any(|open| *open < 0.5)).count();
    let mut together = 0;
    for _ in 0..60 {
        run_for(cx, 1. / 60.);
        together = together.max(shut(cx));
    }
    assert!(together < 2, "{together} blink at once as it comes back");
    assert!(run_for(cx, 60.).0 > 0, "they blink and glance again");
}

/// A list of one bot at work and one at rest over a long text, scrolled by its handle.
struct Scrolled(gpui::ScrollHandle);

impl gpui::Render for Scrolled {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _};
        let look = |material: Option<&str>| kuvo_box::areas::Look { color: "sky".into(), shape: "round".into(), face: "calm".into(), material: material.map(str::to_owned) };
        gpui::div().id("list").size_full().overflow_y_scroll().track_scroll(&self.0)
            .child(kuvo::bot_face::bot_face("bot_rests", &look(None), px(40.)))
            .child(kuvo::bot_face::bot_face("bot_works", &look(Some("plush")), px(40.)))
            .child(gpui::div().flex_none().h(px(4_000.)))
    }
}

/// Scrolled out of sight no bot asks for a frame, whatever it does; scrolled back each is where it
/// would be by then, and moves on.
#[gpui::test]
fn bots_scrolled_out_of_sight_draw_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bot_face::tell("bot_works", State::Working, Duration::ZERO, cx);
    });
    let handle = gpui::ScrollHandle::new();
    let window = cx.add_window({
        let handle = handle.clone();
        move |_, _| Scrolled(handle)
    });
    let root = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(300.), px(400.)));
    cx.update(|window, _| window.activate_window());
    assert!(run_for(cx, 10.).0 > 60, "in sight they move");

    let mut scroll = |cx: &mut VisualTestContext, y: f32| {
        handle.set_offset(gpui::point(px(0.), px(y)));
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    };
    scroll(cx, -1_000.);
    run_for(cx, 1.);
    assert_eq!(run_for(cx, 120.).0, 0, "out of sight nothing is drawn");
    assert!(!scheduled(cx), "and nothing waits to be");

    scroll(cx, -20.);
    assert!(run_for(cx, 10.).0 > 60, "half in sight they move again");
}

/// A window of one large face, as the app's first minutes draw Chief.
struct UpClose(&'static str);

impl gpui::Render for UpClose {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        let look = kuvo_box::areas::Look { color: "indigo".into(), shape: "round".into(), face: "bright".into(), material: None };
        kuvo::bot_face::bot_face(self.0, &look, px(120.))
    }
}

/// Up close a bot looks where it's told to, and draws nothing more once it does. It can take
/// another's place without a jump: how it moves and where it looks go on.
#[gpui::test]
fn a_bot_up_close_looks_where_its_told_and_goes_on_as_another(cx: &mut TestAppContext) {
    use kuvo::bot_face::{Sight, becomes, look, pose_of, tell};
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let window = cx.add_window(|_, _| UpClose("opening:chief"));
    let root = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    let up_close = |cx: &mut VisualTestContext, id: &str| cx.update(|_, cx| pose_of(id, 120., cx)).expect("drawn");
    let right = Sight::At([60., 60.], [600., 60.]);
    run_for(cx, 0.5);
    cx.update(|_, cx| look("opening:chief", "bright", right, cx));
    run_for(cx, 0.6);
    let there = up_close(cx, "opening:chief");
    assert!((there.gx - 0.36).abs() < 0.01 && there.gy.abs() < 0.01, "{} {}", there.gx, there.gy);
    // (Said again at every frame, as the opening does, it's nothing new.)
    cx.update(|_, cx| look("opening:chief", "bright", right, cx));
    run_for(cx, 60.);
    let (drew, _) = run_for(cx, 60.);
    assert!(drew < 60 * 60 / 4, "it only blinks: {drew} of 3600 ticks");

    // The box says what Chief does while the opening still draws him under its own name.
    cx.update(|_, cx| tell("bot_chief", State::Idle, Duration::ZERO, cx));
    cx.update(|_, cx| look("opening:chief", "bright", Sight::At([60., 60.], [60., 600.]), cx));
    run_for(cx, 0.1);
    let before = up_close(cx, "opening:chief");
    root.update_in(cx, |root, _, cx| {
        becomes("opening:chief", "bot_chief", cx);
        root.0 = "bot_chief";
        cx.notify();
    });
    cx.run_until_parked();
    let after = up_close(cx, "bot_chief");
    assert!((after.gy - before.gy).abs() < 0.02 && (after.lean - before.lean).abs() < 0.02, "it goes on from where it was");
    run_for(cx, 0.6);
    assert!((up_close(cx, "bot_chief").gy - 0.3).abs() < 0.01, "and gets where it was looking");
    assert!(cx.update(|_, cx| pose_of("opening:chief", 120., cx)).is_none(), "there's one of him");

    // With Reduce Motion it looks there at once.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    run_for(cx, 0.1);
    cx.update(|_, cx| look("bot_chief", "bright", Sight::Along([0.1, -0.2]), cx));
    let (drew, _) = run_for(cx, 0.2);
    let at_once = up_close(cx, "bot_chief");
    assert_eq!([at_once.gx, at_once.gy, drew as f32], [0.1, -0.2, 0.]);
}

/// With Reduce Motion on, each bot shows its state's still pose: nothing is ever scheduled, and a
/// change swaps the pose at once.
#[gpui::test]
fn reduce_motion_shows_still_poses_and_schedules_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    cx.update(|cx| cx.set_reduce_motion(true));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let (drew, _) = run_for(cx, 20.);
    assert_eq!(drew, 0);
    assert!(!cx.update(|_, cx| kuvo::bot_face::faces(cx).borrow().scheduled()));
    box_says(&stand_in, &workspace, cx, "bot_release", json!({ "working": 0, "asking": 0, "blocked": 1, "blockedBy": "limit", "state": "blocked", "since": NOW }));
    let (drew, _) = run_for(cx, 2.);
    assert_eq!(drew, 0);
    let pose = cx.update(|_, cx| kuvo::bot_face::pose_of("bot_release", 40., cx)).unwrap();
    assert_eq!(pose.glyph_amt, 1., "the exclamation mark at once");
    assert!(bounds(cx, "bot-bot_release").is_some());
}

/// Done lasts until you've seen it: opening the bot's conversation tells its box, which says it's
/// idle again (for every client).
#[gpui::test]
fn done_lasts_until_its_conversation_is_seen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // Opening a bot's conversation tells its box, once; what that clears is the box's to say (one
    // that waits on you still does).
    click(cx, "bot-bot_mira");
    click(cx, "bot-chat");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bots/bot_mira/seen").len(), 1);
    assert_eq!(drawn(cx, "bot_mira"), Some(State::NeedsYou));

    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done));
    click(cx, "bot-bot_docs");
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done), "its page isn't its conversation");
    click(cx, "bot-chat");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bots/bot_docs/seen").len(), 1, "its conversation shown: seen");
    let view = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).unwrap();
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Idle));

    // One that finishes while you watch: it's seen at once. (Its row still acts it out.)
    run_for(cx, 2.);
    box_says(&stand_in, &workspace, cx, "bot_release", json!({ "working": 0, "asking": 0, "finished": NOW, "state": "done", "since": NOW }));
    box_says(&stand_in, &workspace, cx, "bot_release", idle(NOW));
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle), "idle, as the box says");
    assert!(furthest(cx, "bot_release", 1.).1 > 0.03, "and glad of it");
}

/// An hour in which a bot finishes 20 times, 4 of them with something for you: how often its box is
/// told you've seen it. In the background nothing goes before you're back, and what it did by itself
/// never does.
#[gpui::test]
fn an_hour_of_a_bot_at_work_tells_its_box_only_whats_new(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_docs", idle(NOW));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    cx.dispatch_action(kuvo::area::ShowBots);
    let told = || stand_in.seen_at("POST", "kuvo/bots/bot_docs/seen").len();
    let hour = |cx: &mut VisualTestContext, from: usize| for turn in from..from + 20 {
        let at = NOW + 180_000. * (turn + 1) as f64;
        let state = if turn % 5 == 0 { "done" } else { "idle" };
        box_says(&stand_in, &workspace, cx, "bot_docs", json!({ "working": 0, "asking": 0, "finished": at, "state": state, "since": at }));
    };
    hour(cx, 0);
    assert_eq!(told(), 0, "its chat is closed");
    click(cx, "bot-bot_docs");
    click(cx, "bot-chat");
    assert_eq!(told(), 1, "you came to it");
    hour(cx, 20);
    assert_eq!(told(), 5, "and what was for you, as it came");

    cx.deactivate_window();
    cx.run_until_parked();
    hour(cx, 40);
    assert_eq!(told(), 5, "nothing as you leave, and nothing while you're away");
    box_says(&stand_in, &workspace, cx, "bot_docs", json!({ "working": 0, "asking": 0, "finished": NOW + 1e7, "state": "done", "since": NOW + 1e7 }));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(told(), 6, "all of it at once, as you're back");
    cx.deactivate_window();
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(told(), 6, "nothing new: nothing goes");
}

/// Nothing replays: a copy drawn after a change (its conversation's header, opened later) shows
/// the state settled, and bots coming back from offline (the box reached again after a sleep)
/// don't play what they did meanwhile, Done's celebration least of all.
#[gpui::test]
fn nothing_replays_on_a_later_copy_or_a_reconnect(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_release");
    box_says(&stand_in, &workspace, cx, "bot_release", json!({ "working": 0, "asking": 0, "finished": NOW, "state": "done", "since": NOW }));
    let celebrating = |cx: &mut VisualTestContext, size: f32| cx.update(|_, cx| kuvo::bot_face::pose_of("bot_release", size, cx).map(|pose| pose.turn.abs() > 0.01 || pose.y + 1. - pose.sy < -0.03).unwrap_or(false));
    run_for(cx, 0.3);
    assert!(celebrating(cx, 40.), "seen finishing in the sidebar: it celebrates");
    run_for(cx, kuvo_ui::bot::motion::CELEBRATION);
    click(cx, "bot-chat");
    assert!(bounds(cx, "bot-chat-title").is_some());
    for _ in 0..30 {
        run_for(cx, 1. / 60.);
        assert!(!celebrating(cx, 22.), "the header's copy, drawn later, doesn't celebrate again");
    }

    // The box can't be reached, then is again: every bot is offline, then back as it is, still.
    let view = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).unwrap();
    assert!(bounds(cx, "bot-bot_docs").is_some(), "Docs Keeper's row on screen");
    stand_in.bots_readable(false);
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Offline));
    run_for(cx, 2.);
    stand_in.bots_readable(true);
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done));
    for _ in 0..90 {
        run_for(cx, 1. / 60.);
        let docs = cx.update(|_, cx| kuvo::bot_face::pose_of("bot_docs", 40., cx).unwrap());
        assert!(docs.turn.abs() < 0.01 && docs.y.abs() < 0.05, "back from offline: no celebration replayed");
    }
}

/// The app follows the box: a bot's state, as its box says it on `kuvo/bots/events`, is drawn as
/// it comes, with nothing read again by hand.
#[gpui::test]
fn the_faces_follow_the_box_live(cx: &mut TestAppContext) {
    // The follows run on threads of their own from the moment the window opens: what they hand on
    // is let in from then, not only from the first wait (#5217).
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    let view = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).unwrap();
    until(cx, &view, |cx| drawn(cx, "bot_release") == Some(State::Idle));
    stand_in.set_bot_now("bot_release", json!({ "working": 1, "asking": 0, "thinking": 1, "state": "thinking", "since": NOW }));
    until(cx, &view, |cx| drawn(cx, "bot_release") == Some(State::Thinking));
    stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 0, "blocked": 1, "blockedBy": "error", "state": "blocked", "since": NOW }));
    until(cx, &view, |cx| drawn(cx, "bot_release") == Some(State::Blocked));
    assert!(bounds(cx, "bot-bot_release").is_some());
}

#[gpui::test]
fn a_failed_sessions_list_leaves_each_bots_source_independent(cx: &mut TestAppContext) {
    // The follows run on threads of their own from the moment the window opens: what they hand on
    // is let in from then, not only from the first wait (#5217).
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.sessions_readable(false);
    stand_in.bots_readable(false);
    let peer = stand_in.peer_box("key_devbox").expect("devbox");
    stand_in.move_bot("bot_release", "devbox");
    peer.add_bot("bot_release", "Release Captain", json!({ "color": "lime", "shape": "pebble", "face": "calm" }));
    // At work on devbox, as devbox tells this computer's box (the app asks only its own box).
    let working = json!({ "working": 1, "asking": 0, "state": "working", "since": NOW });
    peer.set_bot_now("bot_release", working.clone());
    stand_in.set_bot_now("bot_release", working);

    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    until(cx, &workspace, |cx| {
        workspace.read_with(cx, |workspace, _| matches!(workspace.lists(), kuvo::workspace::Lists::Failed(_)))
    });
    stand_in.bots_readable(true);
    until(cx, &workspace, |cx| bounds(cx, "bot-bot_docs").is_some());
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done));
    until(cx, &workspace, |cx| drawn(cx, "bot_release") == Some(State::Working));
    assert_eq!(drawn(cx, "bot_scout"), Some(State::Offline), "Computers lists Studio as away");
    assert!(bounds(cx, "bot-bot_docs").is_some());
    assert!(bounds(cx, "elsewhere-bot_release").is_some());

    // Only devbox's Bots feed fails (this computer's box says it's away). The local bot keeps
    // its state.
    peer.bots_readable(false);
    stand_in.bot_computer_away("bot_release", Some(NOW));
    until(cx, &workspace, |cx| drawn(cx, "bot_release") == Some(State::Offline));
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Done));

    // The same peer snapshot restores its face while Sessions still fails.
    peer.bots_readable(true);
    stand_in.bot_computer_away("bot_release", None);
    until(cx, &workspace, |cx| drawn(cx, "bot_release") == Some(State::Working));
    assert_eq!(drawn(cx, "bot_scout"), Some(State::Offline));
    assert!(workspace.read_with(cx, |workspace, _| matches!(workspace.lists(), kuvo::workspace::Lists::Failed(_))));
}

/// A bot on a computer that's away says when it was last seen, never "Can’t be reached"; once
/// its box says the computer answers again, the row is live with no step of yours.
#[gpui::test]
fn a_bot_on_a_computer_that_comes_back_goes_live_as_its_box_says(cx: &mut TestAppContext) {
    // The follows run on threads of their own from the moment the window opens: what they hand on
    // is let in from then, not only from the first wait (#5217).
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Release Captain lives on studio-mini, which hasn't been heard from for three hours.
    stand_in.move_bot("bot_release", "studio-mini");
    stand_in.bot_computer_away("bot_release", Some(NOW - 3.0 * 3_600_000.0));
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.show_area(Area::Bots, window, cx);
    });
    until(cx, &workspace, |cx| bounds(cx, "elsewhere-bot_release").is_some() && drawn(cx, "bot_release").is_some());
    assert_eq!(drawn(cx, "bot_release"), Some(State::Offline));
    assert!(bounds(cx, "bot-line-bot_release-Offline · seen 3h").is_some(), "when studio-mini was last seen");

    // It answers again: live, with no step of yours.
    stand_in.bot_computer_away("bot_release", None);
    until(cx, &workspace, |cx| drawn(cx, "bot_release") != Some(State::Offline));
    assert!(bounds(cx, "bot-line-bot_release-Offline · seen 3h").is_none(), "live again: no last seen");
}

/// A bot on a computer only switching to a new release isn't away: its row stays as it is, saying
/// "Updating…", never greyed or "seen now" (the user, 11-23, beta.45 to 46).
#[gpui::test]
fn a_bot_on_a_computer_switching_to_a_new_release_stays_live_saying_updating(cx: &mut TestAppContext) {
    // The follows run on threads of their own from the moment the window opens: what they hand on
    // is let in from then, not only from the first wait (#5217).
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.move_bot("bot_release", "studio-mini");
    stand_in.bot_computer_updating("bot_release", true);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.show_area(Area::Bots, window, cx);
    });
    until(cx, &workspace, |cx| bounds(cx, "elsewhere-bot_release").is_some() && drawn(cx, "bot_release").is_some());
    assert_ne!(drawn(cx, "bot_release"), Some(State::Offline), "not greyed as away");
    assert!(bounds(cx, "bot-line-bot_release-Updating…").is_some(), "says it's updating");
}

/// Seeing a reply may finish its celebration, but fresh work or a question interrupts it.
#[gpui::test]
fn every_live_state_can_interrupt_done(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let bot = "bot_release";
    // The box checks the very same vectors from session facts to wire values.
    let vectors: serde_json::Value = serde_json::from_str(include_str!("../../../box/test/fixtures/bot-states.json")).unwrap();
    let said = |name: &str| {
        vectors["cases"].as_array().unwrap().iter()
            .find(|case| case.get("sessions").is_some() && case["expect"]["now"]["state"] == name)
            .unwrap()["expect"]["now"].clone()
    };
    for (name, state) in [
        ("needsYou", State::NeedsYou),
        ("thinking", State::Thinking),
        ("working", State::Working),
        ("blocked", State::Blocked),
    ] {
        box_says(&stand_in, &workspace, cx, bot, said("done"));
        assert_eq!(drawn(cx, bot), Some(State::Done));
        run_for(cx, 0.4);
        box_says(&stand_in, &workspace, cx, bot, said(name));
        assert_eq!(drawn(cx, bot), Some(state));
        run_for(cx, 0.5);
    }
    // Reading the open chat clears the report immediately. Keep the alert visible for one cycle.
    box_says(&stand_in, &workspace, cx, bot, said("idle"));
    assert_eq!(drawn(cx, bot), Some(State::Blocked));
    run_for(cx, 2.);
    assert_eq!(drawn(cx, bot), Some(State::Idle));
}

/// With only its sessions at work a bot's face rests, in the wide list, the compact one and its
/// conversation's title, and its row says "1 at work" with the green mark. A session that needs you
/// shows on the bot.
#[gpui::test]
fn a_bots_face_rests_while_only_its_sessions_work(cx: &mut TestAppContext) {
    let vectors: serde_json::Value = serde_json::from_str(include_str!("../../../box/test/fixtures/bot-states.json")).unwrap();
    let said = |name: &str| {
        vectors["cases"].as_array().unwrap().iter().find(|case| case["name"].as_str().unwrap().starts_with(name)).unwrap()["expect"]["now"].clone()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_docs", "bot_wren", "bot_scout"] {
        stand_in.set_bot_now(bot, idle(NOW));
    }
    stand_in.set_bot_now("bot_release", said("only a session it started thinks"));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle));
    assert!(bounds(cx, "bot-line-bot_release-1 at work").is_some());
    assert!(bounds(cx, "bot-bot_release-at-work").is_some(), "the green mark");
    click(cx, "bot-bot_release");
    click(cx, "bot-chat");
    assert!(bounds(cx, "bot-chat-title").is_some());
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle), "nor in its conversation's title");

    // Its own turn, then its session's question.
    box_says(&stand_in, &workspace, cx, "bot_release", said("the bot thinks while a session"));
    assert_eq!(drawn(cx, "bot_release"), Some(State::Thinking));
    box_says(&stand_in, &workspace, cx, "bot_release", said("a session it started waits on you"));
    assert_eq!(drawn(cx, "bot_release"), Some(State::NeedsYou));
    assert!(bounds(cx, "bot-bot_release-needs-you").is_some());

    // Folded to faces: the same.
    box_says(&stand_in, &workspace, cx, "bot_release", said("only a session it started thinks"));
    run_for(cx, 2.);
    let edge = bounds(cx, "sidebar-edge").unwrap().center();
    cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(edge - gpui::point(px(210.), px(0.)), gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(edge - gpui::point(px(210.), px(0.)), gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "bot-avatar-bot:bot_release").is_some());
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle));
}

#[gpui::test]
fn a_woken_face_follows_a_fast_display(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_release", json!({"working":1,"asking":0,"thinking":1,"state":"thinking"}));
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    point_at(cx, "bot-bot_release");
    run_for(cx, 0.2);
    for _ in 0..12 {
        let before = frames(cx);
        cx.executor().advance_clock(Duration::from_micros(8333));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert!(frames(cx) > before);
    }
}

#[gpui::test]
fn a_sleeping_sandbox_says_so_on_its_bots_row_face_and_page(cx: &mut TestAppContext) {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};

    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut sandbox = Sandbox::new("Sandbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_Sandbox".into());
    sandbox.row = json!({"reach":"away", "title":"Available"});
    sandbox.said = json!({"standby":{"words":"Standby · wakes automatically"},
        "botStatus":{"asleep":true, "words":"Asleep on Sandbox"}});
    stand_in.cloud(Cloud::signed_in(vec![sandbox.clone()], Licence::Included));
    stand_in.add_peer("key_Sandbox", StandIn::machine(Replies::Never, "Sandbox"));
    stand_in.hold_wakes();
    stand_in.move_bot("bot_release", "Sandbox");
    stand_in.bot_computer_away("bot_release", Some(NOW - 3. * 3_600_000.));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(drawn(cx, "bot_release"), Some(State::Asleep));
    assert!(bounds(cx, "bot-line-bot_release-Asleep on Sandbox").is_some());
    let row = bounds(cx, "elsewhere-bot_release").unwrap();
    assert!(bounds(cx, "bot-avatar-offline").is_none_or(|mark| !row.contains(&mark.center())));
    assert!(bounds(cx, "bot-line-bot_release-Offline · seen 3h").is_none());
    assert_eq!(drawn(cx, "bot_scout"), Some(State::Offline));

    // (Pinned, its face says it to the pointer.)
    let pin = |cx: &mut VisualTestContext, pins: &[&str]| {
        stand_in.change_bots(|bots| bots.pins = Some(pins.iter().map(|id| (*id).to_owned()).collect()));
        workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
        cx.run_until_parked();
    };
    pin(cx, &["bot_release"]);
    let face = bounds(cx, "pin-bot_release").unwrap();
    cx.simulate_mouse_move(face.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "tooltip-Release Captain · Sandbox").is_some() && bounds(cx, "tooltip-detail-Asleep on Sandbox").is_some());
    pin(cx, &[]);
    click(cx, "elsewhere-bot_release");
    // Neither its chat nor its page was ever read here, so its computer is woken for them, once.
    click(cx, "bot-chat-settings");
    assert_eq!(stand_in.wakes_asked("key_Sandbox"), 1);
    assert!(bounds(cx, "bot-lives-Sandbox, waking up").is_some());
    assert_eq!(drawn(cx, "bot_release"), Some(State::Asleep));

    // The Computers stream can change while the bots list stays exactly the same.
    sandbox.row = json!({"reach":"connecting", "title":"Waking…"});
    sandbox.said = json!({"botStatus":{"asleep":false,"words":"Waking Sandbox…"}});
    stand_in.cloud(Cloud::signed_in(vec![sandbox.clone()], Licence::Included));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_release"), Some(State::Idle));
    assert!(bounds(cx, "bot-line-bot_release-Waking Sandbox…").is_some());

    // A live plan alone cannot distinguish sleep from a broken connection.
    sandbox.row = json!({"reach":"away", "title":"Available"});
    sandbox.said = json!({"standby":{"words":"Standby · wakes automatically"}});
    stand_in.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_release"), Some(State::Offline));
    assert!(bounds(cx, "bot-line-bot_release-Offline · seen 3h").is_some());
}

#[gpui::test]
fn a_cached_bot_page_follows_a_late_sandbox_read(cx: &mut TestAppContext) {
    use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};

    let local = StandIn::at(Replies::Never, NOW);
    let owner = local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
    let (workspace, cx) = open(cx, local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    assert!(bounds(cx, "bot-tab-settings").is_some());

    owner.set_down(true);
    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    let area = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).unwrap().clone());
    area.update(cx, |area, cx| area.shown(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "bot-standing-Read only until devbox is back").is_some());

    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some("key_devbox".into());
    sandbox.row = json!({"reach":"away", "title":"Available"});
    sandbox.said = json!({"standby":{"words":"Standby · wakes automatically"},
        "botStatus":{"asleep":true, "words":"Asleep on devbox"}});
    local.cloud(Cloud::signed_in(vec![sandbox.clone()], Licence::Included));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Asleep));
    assert!(bounds(cx, "bot-lives-devbox, asleep").is_some());
    assert!(bounds(cx, "bot-standing-Read only until devbox is back").is_none());
    // (A look picked while it sleeps waits here for it. Offline, nothing can be picked.)
    assert!(bounds(cx, "bot-avatar-edit").is_some());

    for down in [true, false] {
        if !down { local.replace_server(); }
        local.set_down(down);
        workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
        cx.run_until_parked();
        assert_eq!(workspace.read_with(cx, |workspace, _| workspace.computers_current()), !down);
        assert_eq!(drawn(cx, "bot_docs"), Some(State::Asleep));
        assert!(bounds(cx, "bot-line-bot_docs-Asleep on devbox").is_some());
        assert!(bounds(cx, "bot-lives-devbox, asleep").is_some());
        assert_eq!(local.wakes_asked("key_devbox"), 0);
    }

    // A newer answer can end standby, even if the sandbox still doesn't answer.
    sandbox.state = "ended";
    sandbox.said = json!({});
    local.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(drawn(cx, "bot_docs"), Some(State::Offline));
    assert!(bounds(cx, "bot-standing-Read only until devbox is back").is_some());
    assert!(bounds(cx, "bot-avatar-edit").is_none());
}
