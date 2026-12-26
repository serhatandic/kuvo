//! The title bar's words in the room its buttons leave, at every width a window can have, against the
//! stand-in box: the title stays readable, and what stands with it gives way first.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::chrome::Frame;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo::yours::{self, Change, TextSize};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
/// The narrowest window (`main.rs`), and one with room for everything.
const NARROWEST: f32 = 720.;
const WIDEST: f32 = 2400.;
const LONG: &str = "What people can still find on their own computer without Wi-Fi";
/// The least of a title that says which it is, at the default text size.
const READABLE: Pixels = px(75.);

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(WIDEST), px(1500.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, name: &'static str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(name)
}

fn click(cx: &mut VisualTestContext, name: &'static str) {
    let at = bounds(cx, name).unwrap_or_else(|| panic!("{name} is drawn"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn frame(cx: &mut VisualTestContext, frame: Frame) {
    cx.update(|window, cx| {
        cx.set_global(frame);
        window.refresh();
    });
}

/// Draws what's open at every width, its column as wide as it goes there, and checks that the title
/// is whole while anything beside it could still give way, that enough of it is left to read, and
/// that nothing runs into the bar's buttons. `second` is the face that goes when there are fewer.
/// Returns whether the title was ever cut.
fn holds(cx: &mut VisualTestContext, said: &str, second: Option<&'static str>) -> bool {
    cx.simulate_resize(size(px(WIDEST), px(900.)));
    cx.run_until_parked();
    let whole = bounds(cx, "window-title").unwrap_or_else(|| panic!("{said}: titled")).size.width;
    let mut cut = false;
    for column in [280., 440.] {
        cx.update(|_, cx| yours::change(Change::SidebarWidth(column), cx));
        for width in (NARROWEST as usize..=1300).step_by(60) {
            cx.simulate_resize(size(px(width as f32), px(900.)));
            cx.run_until_parked();
            let at = format!("{said}, {width} wide, its column {column}");
            let title = bounds(cx, "window-title").unwrap_or_else(|| panic!("{at}: titled"));
            let (context, members) = (bounds(cx, "window-context"), bounds(cx, "group-chat-roster"));
            if title.size.width < whole {
                cut = true;
                assert!(context.is_none(), "{at}: where it is goes before the title is cut");
                assert!(second.is_none_or(|second| bounds(cx, second).is_none()), "{at}: faces go before the title is cut");
                assert!(title.size.width >= READABLE, "{at}: {:?} of {whole:?} is left", title.size.width);
            }
            let row: Vec<_> = [Some(title), context, members, bounds(cx, "notifications")].into_iter().flatten().collect();
            assert!(row.windows(2).all(|pair| pair[0].right() <= pair[1].left()), "{at}: {row:?}");
        }
    }
    cut
}

const FACES: [(&str, &str); 2] = [("bot_docs", "Docs"), ("bot_inbox", "Inbox")];
const LOGOS: [(&str, Option<&str>); 3] = [("Neon", Some("codex")), ("Argon", Some("claude-code")), ("Xenon", Some("grok-cli"))];

#[gpui::test]
fn a_group_chats_title_stays_readable_beside_its_members(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.group_chat_has(&FACES, &LOGOS);
    let (_, cx) = open(cx, stand_in.clone());
    for (bots, sessions, second) in [
        (&FACES[..], &LOGOS[..], Some("group-members-face-bot_docs")),
        (&[], &LOGOS, Some("group-members-face-ses_neon")),
        (&[], &LOGOS[..1], None),
        (&[], &[], None),
    ] {
        for (name, long) in [("Offline", false), ("Offline search", false), (LONG, true)] {
            stand_in.group_chat_has(bots, sessions);
            stand_in.group_chat_is_called(name);
            // (Read again as it's opened again.)
            cx.simulate_resize(size(px(WIDEST), px(1500.)));
            cx.run_until_parked();
            click(cx, "bot-bot_mira");
            click(cx, "group-group_chat_search");
            let said = format!("“{name}” with {} members", 1 + bots.len() + sessions.len());
            frame(cx, Frame::Mac);
            assert_eq!(holds(cx, &said, second), long, "{said}: cut only when it's long");
            // (The window's own buttons take from the same room.)
            frame(cx, Frame::Windows { maximized: false });
            holds(cx, &format!("{said}, on Windows"), second);
        }
    }
}

/// With room for its faces but not all of them, a chat shows its leader and counts the others; open,
/// they stay whatever the room, so there's always a way to close them.
#[gpui::test]
fn a_group_chat_shows_fewer_members_before_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.group_chat_has(&FACES, &LOGOS);
    stand_in.group_chat_is_called(LONG);
    let (_, cx) = open(cx, stand_in);
    click(cx, "group-group_chat_search");
    assert!(bounds(cx, "group-members-face-bot_docs").is_some() && bounds(cx, "group-members-more-3").is_some());
    cx.simulate_resize(size(px(NARROWEST), px(900.)));
    cx.run_until_parked();
    assert!(bounds(cx, "group-members-face-bot_mira").is_some() && bounds(cx, "group-members-more-5").is_some());
    assert!(bounds(cx, "group-members-face-bot_docs").is_none());

    frame(cx, Frame::Windows { maximized: false });
    cx.update(|_, cx| yours::change(Change::SidebarWidth(440.), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "group-chat-roster").is_none(), "none where the title needs all of it");
    cx.simulate_resize(size(px(WIDEST), px(900.)));
    cx.run_until_parked();
    click(cx, "group-chat-roster");
    cx.simulate_resize(size(px(NARROWEST), px(900.)));
    cx.run_until_parked();
    assert!(bounds(cx, "group-chat-choice-1").is_some());
    click(cx, "group-chat-roster");
    assert!(bounds(cx, "group-chat-choice-1").is_none());
}

#[gpui::test]
fn a_bots_and_a_sessions_title_stay_readable_too(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let look = json!({ "color": "sky", "shape": "round", "face": "calm" });
    stand_in.add_bot("bot_long", LONG, look);
    let (_, cx) = open(cx, stand_in);
    frame(cx, Frame::Mac);
    for (row, said, long) in [("bot-bot_mira", "a bot", false), ("bot-bot_long", "a bot with a long name", true), ("session-project-ses_signup", "a session", true)] {
        for text in [TextSize::Default, TextSize::Larger] {
            cx.update(|_, cx| yours::change(Change::TextSize(text), cx));
            cx.simulate_resize(size(px(WIDEST), px(1500.)));
            cx.run_until_parked();
            click(cx, row);
            assert_eq!(holds(cx, &format!("{said}, {text:?}"), None), long, "{said}");
        }
    }
}

/// A page's place is its way up, so it's there at every width: by its name while the title has
/// room beside it, else by its mark, and never over the title or the bar's buttons.
#[gpui::test]
fn the_way_up_is_there_at_every_width(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    for title in ["Release", LONG] {
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.marketplace().update(cx, |view, cx| view.open_skill_page(title, window, cx));
            workspace.show_area(kuvo::area::Area::Marketplace, window, cx);
        });
        cx.run_until_parked();
        let mut ways = std::collections::HashSet::new();
        for appears in [Frame::Mac, Frame::Windows { maximized: false }] {
            frame(cx, appears);
            for column in [280., 440.] {
                cx.update(|_, cx| yours::change(Change::SidebarWidth(column), cx));
                for width in (NARROWEST as usize..=1500).step_by(60) {
                    cx.simulate_resize(size(px(width as f32), px(900.)));
                    cx.run_until_parked();
                    let at = format!("“{title}”, {width} wide, its column {column}");
                    let up = bounds(cx, "window-up").unwrap_or_else(|| panic!("{at}: no way up"));
                    let titled = bounds(cx, "window-title").unwrap_or_else(|| panic!("{at}: titled"));
                    let bell = bounds(cx, "notifications").unwrap();
                    assert!(up.right() <= titled.left() && titled.right() <= bell.left(), "{at}: {up:?} {titled:?} {bell:?}");
                    assert!(titled.size.width >= px(40.), "{at}: {:?} of the title is left", titled.size.width);
                    ways.insert(up.size.width > px(40.));
                }
            }
        }
        assert!(ways.contains(&true), "“{title}”: by its name where there's room");
        assert!(ways.contains(&false), "“{title}”: by its mark once the title would be cut short");
    }
}
