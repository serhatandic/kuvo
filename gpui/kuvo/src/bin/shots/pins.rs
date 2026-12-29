//! What's pinned on top of the bots, in every state (`pins-*`): how many, each mark, the two menus,
//! a drag, two with one name, and what's missing or away.

use gpui::{AnyWindowHandle, Context, HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, Window, point, px};
use kuvo::stand_in::StandIn;
use kuvo::{Workspace, area::Area};
use serde_json::json;

const HOUR: f64 = 3_600_000.0;

/// The middle of the pinned face at `place` (from 0), and of the first row under one row of faces.
fn face(place: usize) -> Point<Pixels> {
    point(px(51. + 88. * (place % 3) as f32), px(125. + 88. * (place / 3) as f32))
}

/// The same in a somewhat wider sidebar (`pins-names*`).
fn wider_face(place: usize) -> Point<Pixels> {
    point(px(57. + 100. * place as f32), px(130.))
}

fn row(place: usize) -> Point<Pixels> {
    point(px(160.), px(222. + 58. * place as f32))
}

pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    let pin = |ids: &[&str]| {
        let pins = ids.iter().map(|id| (*id).to_owned()).collect();
        stand_in.change_bots(|bots| bots.pins = Some(pins));
    };
    stand_in.live_group_chat();
    let busy = || {
        stand_in.set_bot_now("bot_mira", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": now - 60_000. }));
        stand_in.set_bot_now("bot_inbox", json!({ "working": 1, "asking": 0, "state": "working", "since": now - 90_000. }));
        stand_in.set_bot_wakes("bot_release", vec![json!({ "id": "wake_rel", "due": now / 1000. + 3. * 3600., "every": "1d", "summary": "Check Friday beta readiness", "cancelKey": "wake_rel" })], Vec::new());
        stand_in.add_bot("bot_ops", "Ops Watcher", json!({ "color": "orange", "shape": "capsule", "face": "bright" }));
        stand_in.set_bot_now("bot_ops", json!({ "working": 0, "asking": 0, "blocked": 1, "blockedBy": "limit", "state": "blocked", "since": now - 120_000. }));
    };
    if slug.starts_with("pins-alone") {
        stand_in.with_chief(true);
        match slug {
            "pins-alone-long-name" => {
                stand_in.add_bot("bot_long", "Quarterly Infrastructure Reliability Watcher", json!({ "color": "sky", "shape": "bloom", "face": "calm" }));
                pin(&["bot_long"]);
            }
            "pins-alone-group-chats" => pin(&["group_chat_search"]),
            "pins-alone-then-two" => pin(&["bot_chief", "bot_mira"]),
            _ => pin(&["bot_chief"]),
        }
        return;
    }
    busy();
    if slug.starts_with("pins-names") {
        stand_in.with_chief(true);
        stand_in.add_bot("bot_foreman", "Build Foreman", json!({ "color": "orange", "shape": "round", "face": "bright" }));
        stand_in.add_bot("bot_site", "Site Manager", json!({ "color": "violet", "shape": "bloom", "face": "calm" }));
        stand_in.set_bot_now("bot_foreman", json!({ "working": 1, "asking": 0, "state": "working", "since": now - 90_000. }));
        pin(&["bot_chief", "bot_foreman", "bot_site"]);
        return;
    }
    match slug.trim_start_matches("pins-") {
        "one" => pin(&["bot_mira"]),
        "two" | "dragging" | "row-menu" => pin(&["bot_mira", "bot_inbox"]),
        "nine" | "narrow" => pin(&["bot_mira", "bot_inbox", "bot_docs", "group_chat_search", "bot_release", "bot_ops", "bot_wren", "bot_scout"]),
        "five" | "smallest" | "widest" => {
            stand_in.add_bot("bot_long", "Quarterly Infrastructure Reliability Watcher", json!({ "color": "sky", "shape": "bloom", "face": "calm" }));
            pin(&["bot_mira", "bot_inbox", "group_chat_search", "bot_docs", "bot_long"]);
        }
        "same-name" => {
            stand_in.add_bot("bot_wren_here", "Wren", json!({ "color": "sky", "shape": "bloom", "face": "calm" }));
            pin(&["bot_wren_here", "bot_wren", "bot_mira"]);
        }
        "coming" => {
            pin(&["bot_far", "bot_mira", "bot_docs"]);
            stand_in.bots_pending_from("studio-mini", true);
        }
        "unheard" => pin(&["bot_far", "bot_mira", "bot_docs"]),
        "away" => {
            stand_in.move_bot("bot_inbox", "studio-mini");
            stand_in.bot_computer_away("bot_inbox", Some(now - 3.0 * HOUR));
            pin(&["bot_mira", "bot_inbox", "bot_docs"]);
        }
        "waiting" => {
            pin(&["bot_mira", "bot_inbox"]);
            stand_in.change_bots(|bots| bots.pins_waiting = Some(json!({ "computer": "lab", "updates": false })));
        }
        "bots-failed" => stand_in.bots_readable(false),
        "one-computer" => {
            stand_in.change_bots(|bots| {
                bots.elsewhere.clear();
                bots.held.clear();
            });
            pin(&["bot_mira"]);
        }
        _ => pin(&["bot_mira", "bot_inbox", "bot_docs"]),
    }
}

pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    // (What the one before took up is still held.)
    cx.stop_active_drag(window);
    workspace.show_area(Area::Bots, window, cx);
}

/// What the pointer does once the screen is drawn.
pub fn then(slug: &str, any: AnyWindowHandle, cx: &mut HeadlessAppContext) -> anyhow::Result<()> {
    let modifiers = Modifiers::default();
    let to = |position, pressed_button| PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, modifiers });
    let down = |position, button| PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false });
    let up = |position, button| PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 });
    let steps = match slug.trim_start_matches("pins-") {
        "pointer" | "unheard" => vec![to(face(0), None)],
        "selected" => vec![down(face(0), MouseButton::Left), up(face(0), MouseButton::Left)],
        "names" => vec![down(wider_face(1), MouseButton::Left), up(wider_face(1), MouseButton::Left), to(wider_face(0), None)],
        "names-row" => vec![down(row(0), MouseButton::Left), up(row(0), MouseButton::Left)],
        "row-menu" => vec![down(row(0), MouseButton::Right), up(row(0), MouseButton::Right)],
        "face-menu" => vec![down(face(1), MouseButton::Right), up(face(1), MouseButton::Right)],
        "alone-dragging" => {
            let left = Some(MouseButton::Left);
            vec![down(row(1), MouseButton::Left), to(row(1) + point(px(4.), px(-8.)), left), to(row(0), left), to(face(1) + point(px(-10.), px(30.)), left)]
        }
        "dragging" => {
            let left = Some(MouseButton::Left);
            vec![down(row(1), MouseButton::Left), to(row(1) + point(px(4.), px(-8.)), left), to(row(0), left), to(face(2) + point(px(-20.), px(30.)), left)]
        }
        "waiting" => {
            // (Pinned from the row's menu: its first entry.)
            let entry = row(0) + point(px(40.), px(20.));
            vec![down(row(0), MouseButton::Right), up(row(0), MouseButton::Right), to(entry, None), down(entry, MouseButton::Left), up(entry, MouseButton::Left)]
        }
        _ => return Ok(()),
    };
    for step in steps {
        cx.update_window(any, |_, window, cx| {
            window.dispatch_event(step, cx);
            window.refresh();
        })?;
        cx.run_until_parked();
    }
    if slug == "pins-names" {
        // (Before its tooltip comes over the names.)
        return Ok(());
    }
    cx.advance_clock(std::time::Duration::from_millis(600));
    cx.run_until_parked();
    Ok(())
}
