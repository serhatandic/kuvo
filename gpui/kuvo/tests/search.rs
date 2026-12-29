//! The one search for everything (⌘K), against the stand-in box: what it finds and in which order,
//! what nothing typed shows, answers that come late, computers that don't answer, and opening each
//! kind of thing from the keyboard and the pointer.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const DAY: f64 = 86_400_000.;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(stand_in), false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.read_bots_at_once(cx);
    });
    cx.run_until_parked();
    keyboard_at_the_start(&workspace, cx);
    (workspace, cx)
}

/// The keyboard where the app puts it as it starts.
fn keyboard_at_the_start(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| {
        let landing = gpui::Focusable::focus_handle(workspace.landing().read(cx), cx);
        window.focus(&landing, cx);
    });
    cx.run_until_parked();
}

fn sample() -> StandIn {
    StandIn::at(Replies::Never, NOW)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// That these are all there, each under the one before it.
fn in_order(cx: &mut VisualTestContext, selectors: &[&str]) {
    let tops: Vec<Pixels> = selectors.iter().map(|selector| bounds(cx, selector).unwrap_or_else(|| panic!("{selector:?} isn't drawn")).top()).collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{selectors:?} at {tops:?}");
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let rect = bounds(cx, selector).unwrap_or_else(|| panic!("{selector:?} isn't drawn"));
    cx.simulate_click(rect.center(), Modifiers::default());
    cx.run_until_parked();
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn search(cx: &mut VisualTestContext, words: &str) {
    if !shown(cx, "search") {
        keys(cx, "secondary-k");
    }
    keys(cx, "secondary-a backspace");
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn opened(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned))
}

fn picked(workspace: &Entity<Workspace>, area: Area, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.area(), area);
        workspace.area_view(area)?.read(cx).selected().map(str::to_owned)
    })
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()).unwrap_or_default())
}

fn answer(workspace: &Entity<Workspace>, conversations: bool, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| workspace.answer_search(conversations, window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_keys_open_it_from_every_area_and_put_it_away_with_the_keyboard_back_where_it_was(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    for area in Area::ALL {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(area, window, cx));
        cx.run_until_parked();
        let focus = cx.update(|window, cx| window.focused(cx));
        keys(cx, "secondary-k");
        assert!(shown(cx, "search"), "over {area:?}");
        keys(cx, "secondary-k");
        assert!(!shown(cx, "search"));
        keys(cx, "secondary-k escape");
        assert!(!shown(cx, "search"));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focus, "{area:?} has the keyboard again");
        assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), area);
    }
    // A press beside it puts it away too.
    let focus = cx.update(|window, cx| window.focused(cx));
    keys(cx, "secondary-k");
    cx.simulate_click(gpui::point(px(20.), px(700.)), Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "search"));
    assert_eq!(cx.update(|window, cx| window.focused(cx)), focus, "with the keyboard where it was");
}

#[gpui::test]
fn each_kind_is_found_by_name_under_its_heading_in_one_order(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.rename_bot("bot_mira", "Launch Mira");
    stand_in.set_facts("ses_signup", |facts| facts["title"] = json!("Launch the sign-up form"));
    stand_in.set_facts("ses_dark", |facts| (facts["title"], facts["archived"], facts["updated"]) = (json!("Launch dark mode"), json!(true), json!(NOW - 30. * DAY)));
    stand_in.add_bots_session("ses_theirs", "Launch checklist", "bot_mira", Some("website"), NOW - DAY, "Ask before tagging.");
    let (_, cx) = open(cx, stand_in);
    search(cx, "LAUNCH");
    in_order(cx, &["search-bots/bot:bot_mira", "search-bots/group_chat:group_chat_grplaunch:keyA", "search-sessions/ses_signup", "search-sessions/ses_theirs", "search-sessions/ses_dark", "search-queue/item:wqi_235"]);
}

#[gpui::test]
fn a_number_finds_its_item_and_opens_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    for typed in ["#232", "232"] {
        search(cx, typed);
        assert!(shown(cx, "search-queue/item:wqi_232"), "{typed}");
        keys(cx, "enter");
        assert!(!shown(cx, "search"));
        assert_eq!(picked(&workspace, Area::Queue, cx).as_deref(), Some("item:wqi_232"), "{typed}");
    }
    // By what it says, too.
    search(cx, "Retry-After");
    assert!(shown(cx, "search-queue/item:wqi_232"));
}

#[gpui::test]
fn places_are_found_by_name_and_by_what_is_on_them(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    search(cx, "models");
    keys(cx, "enter");
    assert_eq!(picked(&workspace, Area::Settings, cx).as_deref(), Some("yours/agents"), "Settings › Models is on Sessions there");
    search(cx, "text size");
    assert!(shown(cx, "search-places/yours/general"));
    search(cx, "market");
    click(cx, "search-places/area:marketplace");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
}

#[gpui::test]
fn what_was_said_comes_last_and_only_from_three_characters(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.add_bots_session("ses_theirs", "Checklist", "bot_mira", None, NOW - DAY, "Redis keeps the counters of a plan.");
    let (workspace, cx) = open(cx, stand_in);
    search(cx, "re");
    assert!(!shown(cx, "search-said/ses_limits") && !shown(cx, "search-looking"));
    search(cx, "redis");
    assert!(shown(cx, "search-said/ses_limits") && shown(cx, "search-said/ses_theirs"), "a bot's too");
    click(cx, "search-said/ses_limits");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_limits"));
}

#[gpui::test]
fn what_comes_later_goes_under_what_is_shown_and_the_highlight_stays(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_facts("ses_signup", |facts| facts["title"] = json!("Launch the sign-up form"));
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Launch dark mode"));
    stand_in.add_bots_session("ses_theirs", "Checklist", "bot_mira", Some("website"), NOW, "Tag it before the launch.");
    let (workspace, cx) = open(cx, stand_in);
    workspace.update(cx, |workspace, _| workspace.hold_search());
    search(cx, "launch");
    let names = ["search-sessions/ses_signup", "search-sessions/ses_dark"];
    let before = names.map(|name| bounds(cx, name).expect("names are there at once"));
    assert!(shown(cx, "search-looking") && !shown(cx, "search-nothing") && !shown(cx, "search-queue/item:wqi_235"));
    keys(cx, "down down");
    answer(&workspace, false, cx);
    assert_eq!(names.map(|name| bounds(cx, name).unwrap()), before, "nothing moved");
    in_order(cx, &["search-sessions/ses_dark", "search-queue/item:wqi_235"]);
    assert!(shown(cx, "search-looking"), "conversations are still looked in");
    let item = bounds(cx, "search-queue/item:wqi_235");
    answer(&workspace, true, cx);
    assert_eq!(names.map(|name| bounds(cx, name).unwrap()), before);
    assert_eq!(bounds(cx, "search-queue/item:wqi_235"), item);
    in_order(cx, &["search-queue/item:wqi_235", "search-said/ses_theirs"]);
    assert!(!shown(cx, "search-looking"));
    keys(cx, "enter");
    let second = if before[0].top() < before[1].top() { "ses_dark" } else { "ses_signup" };
    assert_eq!(opened(&workspace, cx).as_deref(), Some(second), "the row highlighted before");
}

#[gpui::test]
fn return_before_anything_is_found_opens_the_first_as_it_comes(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    workspace.update(cx, |workspace, _| workspace.hold_search());
    search(cx, "#232");
    keys(cx, "enter");
    assert!(shown(cx, "search"));
    answer(&workspace, false, cx);
    assert_eq!(picked(&workspace, Area::Queue, cx).as_deref(), Some("item:wqi_232"));
    // Typing on takes it back.
    search(cx, "#23");
    keys(cx, "enter");
    cx.simulate_input("5");
    cx.run_until_parked();
    answer(&workspace, false, cx);
    assert!(shown(cx, "search"));
}

#[gpui::test]
fn a_computer_that_does_not_answer_is_said_once_and_nothing_found_is_not_the_last_word(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_search_away(&["hetzner"]);
    let (_, cx) = open(cx, stand_in.clone());
    search(cx, "redis");
    assert!(shown(cx, "search-said/ses_limits") && shown(cx, "search-away"));
    search(cx, "zebra");
    assert!(shown(cx, "search-nothing") && shown(cx, "search-away"));

    // Conversations that couldn't be searched at all can be tried again.
    stand_in.set_search_away(&[]);
    stand_in.set_search_fails(true);
    search(cx, "redis");
    assert!(shown(cx, "search-failed") && !shown(cx, "search-said/ses_limits"));
    stand_in.set_search_fails(false);
    click(cx, "search-failed-action");
    assert!(!shown(cx, "search-failed") && shown(cx, "search-said/ses_limits"));
    // By the keyboard too: it's under the last row, or all there is.
    stand_in.set_search_fails(true);
    search(cx, "sliding window");
    assert!(shown(cx, "search-failed"));
    // (Tab goes to its Try Again and back to the field, never out of the search.)
    let field = cx.update(|window, cx| window.focused(cx));
    for back in [false, true] {
        keys(cx, "tab");
        assert!(shown(cx, "search-failed"));
        assert_eq!(cx.update(|window, cx| window.focused(cx)) == field, back);
    }
    keys(cx, "tab escape");
    assert!(!shown(cx, "search"), "Escape closes it from there too");
    search(cx, "sliding window");
    stand_in.set_search_fails(false);
    keys(cx, "down enter");
    assert!(!shown(cx, "search-failed") && shown(cx, "search-said/ses_limits"));
}

#[gpui::test]
fn an_older_kuvo_leaves_out_what_it_cannot_name(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_lacks(&[kuvo_box::search::NAMES]);
    let (_, cx) = open(cx, stand_in);
    search(cx, "#232");
    assert!(!shown(cx, "search-queue/item:wqi_232") && !shown(cx, "search-queue-failed"));
    assert!(shown(cx, "search-nothing"));
    search(cx, "redis");
    assert!(shown(cx, "search-said/ses_limits"), "the rest is as it was");
}

#[gpui::test]
fn nothing_typed_shows_what_waits_then_where_you_were(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    search(cx, "Launch");
    click(cx, "search-bots/group_chat:group_chat_grplaunch:keyA");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_dark", window, cx));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_limits", window, cx));
    cx.run_until_parked();
    keys(cx, "secondary-k");
    click(cx, "search-waiting/more");
    in_order(cx, &["search-waiting/ses_cms", "search-waiting/bot:bot_inbox", "search-waiting/group_chat:group_chat_grpplanning:keyA", "search-waiting/item:wqi_232", "search-been/ses_dark", "search-been/group_chat:group_chat_grplaunch:keyA"]);
    assert!(!shown(cx, "search-been/ses_limits"), "not where you are");
    click(cx, "search-been/ses_dark");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_dark"));
}

#[gpui::test]
fn the_first_day_it_offers_places_once_it_is_known_that_nothing_waits(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::empty(Replies::Never));
    workspace.update(cx, |workspace, _| workspace.hold_search());
    keys(cx, "secondary-k");
    assert!(!shown(cx, "search-go-to/area:queue"), "not before the box said that nothing waits");
    answer(&workspace, false, cx);
    in_order(cx, &["search-go-to/area:queue", "search-go-to/area:marketplace", "search-go-to/area:settings"]);
    keys(cx, "down enter");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
}

#[gpui::test]
fn lists_not_read_yet_are_said_to_be_loading_never_as_nothing_found(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(sample()), false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.drop_opening(cx);
    });
    keyboard_at_the_start(&workspace, cx);
    search(cx, "Mira");
    assert!(shown(cx, "search-loading") && !shown(cx, "search-nothing"));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.read_at_once(cx);
        workspace.read_bots_at_once(cx);
    });
    cx.run_until_parked();
    assert!(!shown(cx, "search-loading") && shown(cx, "search-bots/bot:bot_mira"), "its name comes with the list");
}

#[gpui::test]
fn hundreds_are_counted_and_the_rest_opens_in_place(cx: &mut TestAppContext) {
    let stand_in = sample();
    for n in 0..120 {
        stand_in.add_bots_session(&format!("ses_flood{n}"), &format!("Flood {n}"), "bot_mira", Some("website"), NOW - n as f64, "");
    }
    let (workspace, cx) = open(cx, stand_in);
    search(cx, "flood");
    assert!(shown(cx, "search-sessions/ses_flood4") && !shown(cx, "search-sessions/ses_flood5") && shown(cx, "search-sessions/more"));
    keys(cx, "up enter");
    assert!(shown(cx, "search-sessions/ses_flood49") && shown(cx, "search-sessions/beyond"));
    // The highlight is on the first of those that came.
    keys(cx, "enter");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_flood5"));
}

#[gpui::test]
fn a_result_gone_by_the_time_it_is_pressed_says_so_and_goes(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.add_bots_session("ses_theirs", "Zebra crossing", "bot_mira", Some("website"), NOW, "");
    let (workspace, cx) = open(cx, stand_in.clone());
    let before = opened(&workspace, cx);
    search(cx, "zebra");
    stand_in.remove_session("ses_theirs");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "search-sessions/ses_theirs"), "nothing goes from under the pointer");
    keys(cx, "enter");
    assert!(shown(cx, "search-problem") && !shown(cx, "search-sessions/ses_theirs"));
    assert_eq!(opened(&workspace, cx), before);
    search(cx, "zebr");
    assert!(!shown(cx, "search-problem"), "typing on starts afresh");

    // One in the window's own list, too.
    search(cx, "Mira");
    stand_in.remove_bot("bot_mira");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    click(cx, "search-bots/bot:bot_mira");
    assert!(shown(cx, "search-problem") && !shown(cx, "search-bots/bot:bot_mira"));
}

#[gpui::test]
fn a_bot_a_group_chat_and_an_archived_session_open_from_any_area(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_facts("ses_dark", |facts| facts["archived"] = json!(true));
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Insights, window, cx));
    search(cx, "Mira");
    click(cx, "search-bots/bot:bot_mira");
    assert_eq!(title(&workspace, cx), "Mira");
    assert_eq!(picked(&workspace, Area::Bots, cx).as_deref(), Some("bot:bot_mira"));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Library, window, cx));
    search(cx, "Launch");
    click(cx, "search-bots/group_chat:group_chat_grplaunch:keyA");
    assert_eq!(picked(&workspace, Area::Bots, cx).as_deref(), Some("group_chat:group_chat_grplaunch:keyA"));
    search(cx, "Dark mode");
    click(cx, "search-sessions/ses_dark");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_dark"));
}

#[gpui::test]
fn it_sends_nothing_while_closed_and_asks_once_for_what_is_typed(cx: &mut TestAppContext) {
    let stand_in = sample();
    let (_, cx) = open(cx, stand_in.clone());
    assert_eq!(stand_in.searched(), (0, 0));
    keys(cx, "secondary-k");
    assert_eq!(stand_in.searched(), (1, 0), "nothing typed asks no other computer");
    cx.simulate_input("red");
    cx.run_until_parked();
    assert_eq!(stand_in.searched(), (4, 1));
    keys(cx, "escape");
    let before = stand_in.searched();
    cx.run_until_parked();
    assert_eq!(stand_in.searched(), before);
}

#[gpui::test]
fn where_you_were_is_there_after_a_restart(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(kuvo::yours::FILE);
    cx.update(|cx| kuvo::yours::init(Some(path.clone()), cx));
    let stand_in = sample();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.restore("nearest".into(), window, cx);
        workspace.open_session_now("ses_dark", window, cx);
        workspace.open_session_now("ses_limits", window, cx);
    });
    cx.run_until_parked();
    let kept = kuvo::yours::Store::read(Some(path.clone())).place();
    assert_eq!(kept.been["nearest"], ["session ses_limits", "session ses_dark"]);

    let client = BoxClient::new(stand_in);
    let window = cx.cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(&mut cx.cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), &mut cx.cx).into_mut();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.read_bots_at_once(cx);
        workspace.restore("nearest".into(), window, cx);
        // (Going somewhere before the search is first opened keeps where it was before that.)
        workspace.open_session_now("ses_recipes", window, cx);
        workspace.open_quick_search(window, cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "search-been/ses_dark"));
    assert_eq!(kuvo::yours::Store::read(Some(path)).place().been["nearest"], ["session ses_recipes", "session ses_limits", "session ses_dark"]);
}

/// Another shortcut's place takes the keyboard: the search goes with it, rather than stay without.
#[gpui::test]
fn going_elsewhere_by_its_keys_puts_it_away_and_no_sheet_hides_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    for elsewhere in ["ctrl-3", "secondary-n"] {
        search(cx, "launch");
        keys(cx, elsewhere);
        assert!(!shown(cx, "search"), "{elsewhere}");
    }
    search(cx, "launch");
    keys(cx, "secondary-b");
    assert!(shown(cx, "search"), "what moves no keyboard leaves it");
    keys(cx, "escape");
    workspace.update_in(cx, |workspace, window, cx| workspace.show_shortcuts("", window, cx));
    cx.run_until_parked();
    keys(cx, "secondary-k");
    assert!(!shown(cx, "search"), "not under a sheet");
}

#[gpui::test]
fn group_chats_that_could_not_be_read_are_never_said_not_to_be_there(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.list_group_chats(&[("group_chat_names", "Zeppelin names", json!({}))]);
    stand_in.set_group_chats_fail(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    search(cx, "zeppelin");
    assert!(shown(cx, "search-nothing") && shown(cx, "search-unread"));
    // Once they come they're there, without typing again.
    stand_in.set_group_chats_fail(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "search-nothing") && !shown(cx, "search-unread"));
}

#[gpui::test]
fn what_was_opened_stays_open_as_a_list_comes_late(cx: &mut TestAppContext) {
    let stand_in = sample();
    for n in 0..9 {
        stand_in.add_bots_session(&format!("ses_flood{n}"), &format!("Flood {n}"), "bot_mira", Some("website"), NOW - n as f64, "");
    }
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(stand_in), false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_but_bots_at_once(cx);
    });
    keyboard_at_the_start(&workspace, cx);
    search(cx, "flood");
    keys(cx, "up enter down");
    assert!(shown(cx, "search-sessions/ses_flood6") && shown(cx, "search-loading"));
    // The bots come: the rest stays as it was opened, and the highlight on its row.
    workspace.update_in(cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "search-sessions/ses_flood6") && !shown(cx, "search-loading"));
    keys(cx, "enter");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_flood6"));
}

/// As the app runs it, its box asked on another thread: once for a pause in typing, and an answer
/// for what was typed before never shows.
#[gpui::test]
fn its_box_is_asked_once_for_a_pause_in_typing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = sample();
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    let pause = std::time::Duration::from_millis(300);
    until(cx, |cx| workspace.read_with(cx, |workspace, _| workspace.listing().is_read()));
    workspace.update_in(cx, |workspace, _, cx| workspace.drop_opening(cx));
    keyboard_at_the_start(&workspace, cx);
    keys(cx, "secondary-k");
    until(cx, |_| stand_in.searched() == (1, 0));
    for letter in ["r", "e", "d", "i", "s"] {
        cx.simulate_input(letter);
        cx.executor().advance_clock(pause / 3);
        cx.run_until_parked();
    }
    assert_eq!(stand_in.searched(), (1, 0), "not while it's typed");
    cx.executor().advance_clock(pause);
    until(cx, |cx| shown(cx, "search-said/ses_limits"));
    assert_eq!(stand_in.searched(), (2, 1), "once for the pause");
    // Typed on before the answer: the one for the earlier words isn't shown.
    cx.simulate_input(" zebra");
    cx.executor().advance_clock(pause);
    until(cx, |cx| shown(cx, "search-nothing"));
    assert_eq!(stand_in.searched(), (3, 2));
    keys(cx, "escape");
    cx.executor().advance_clock(pause * 10);
    cx.run_until_parked();
    assert_eq!(stand_in.searched(), (3, 2), "nothing once it's closed");
}

/// A computer that hasn't read all its conversations yet is asked again until it has: what was
/// found stays, what it finds later goes under it, and nothing found isn't the last word before.
#[gpui::test]
fn a_computer_still_reading_its_conversations_is_asked_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = sample();
    stand_in.set_search_incomplete(&["hetzner"]);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(900.)));
    let (typed, first) = (std::time::Duration::from_millis(300), std::time::Duration::from_secs(2));
    until(cx, |cx| workspace.read_with(cx, |workspace, _| workspace.listing().is_read()));
    workspace.update_in(cx, |workspace, _, cx| workspace.drop_opening(cx));
    keyboard_at_the_start(&workspace, cx);
    keys(cx, "secondary-k");
    cx.simulate_input("zircon");
    cx.executor().advance_clock(typed);
    until(cx, |cx| shown(cx, "search-nothing") && shown(cx, "search-looking"));
    assert_eq!(stand_in.searched().1, 1);
    // It read the one that has it, not yet the rest; then asking fails once.
    stand_in.add_bots_session("ses_zircon", "Later", "bot_mira", Some("website"), NOW, "The zircon notes.");
    until(cx, |cx| workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_zircon").is_some()));
    cx.executor().advance_clock(first);
    until(cx, |cx| shown(cx, "search-said/ses_zircon"));
    assert!(shown(cx, "search-looking") && !shown(cx, "search-nothing"));
    stand_in.set_search_fails(true);
    cx.executor().advance_clock(first * 2);
    until(cx, |_| stand_in.searched().1 == 3);
    assert!(shown(cx, "search-said/ses_zircon") && shown(cx, "search-looking") && !shown(cx, "search-failed"));
    stand_in.set_search_fails(false);
    // Try Again for the Work Queue doesn't end that.
    stand_in.set_names_fail(true);
    cx.simulate_input(" n");
    cx.executor().advance_clock(typed);
    until(cx, |cx| shown(cx, "search-queue-failed") && shown(cx, "search-looking"));
    assert_eq!(stand_in.searched().1, 4);
    stand_in.set_names_fail(false);
    click(cx, "search-queue-failed-action");
    cx.executor().advance_clock(typed);
    until(cx, |cx| !shown(cx, "search-queue-failed") && stand_in.searched().1 == 5);
    stand_in.set_search_incomplete(&[]);
    cx.run_until_parked();
    cx.executor().advance_clock(first);
    until(cx, |cx| !shown(cx, "search-looking"));
    assert!(shown(cx, "search-said/ses_zircon"));
    assert_eq!(stand_in.searched().1, 6);
    cx.executor().advance_clock(first * 20);
    cx.run_until_parked();
    assert_eq!(stand_in.searched().1, 6, "nothing more once all is read");
}

fn until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "it never came");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The merged list permits opening a rental's conversation even before this
/// window has a connection to it. Pressing a result uses that same permission.
#[gpui::test]
fn a_sleeping_sandbox_result_opens_before_the_window_reaches_it(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.share_setup_lists();
    stand_in.peer_asleep("key_devbox");
    stand_in.setup_kept(vec![json!({
        "id": "ses_standby", "computer": {"id":"key_devbox","name":"Sandbox"}, "away":false,
        "actions":["open"], "facts":{"kind":"chat","title":"The checklist","directory":"/work","created":1,"updated":2}
    })]);
    stand_in.hold_messages("ses_standby", vec![json!({
        "id":"msg_standby","type":"user","text":"Compare the totals.","time":{"created":2}
    })]);
    let (workspace, cx) = open(cx, stand_in.clone());
    search(cx, "totals");
    assert_eq!(stand_in.wakes_asked("key_devbox"), 0, "finding it there wakes nothing");
    click(cx, "search-said/ses_standby");
    assert!(!shown(cx, "search-problem"));
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_standby"));
    assert!(workspace.read_with(cx, |w, cx| !w.conversation().unwrap().read(cx).client().here()));
}

#[gpui::test]
fn a_gap_in_the_saved_search_is_explained_without_retrying(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_search_notes(&["Sandbox is asleep. Some conversations may be missing."]);
    let (_, cx) = open(cx, stand_in.clone());
    search(cx, "zebra");
    assert!(shown(cx, "search-nothing") && shown(cx, "search-standby"));
    assert!(!shown(cx, "search-away") && !shown(cx, "search-looking"));
    stand_in.set_search_notes(&[]);
    search(cx, "redis");
    assert!(shown(cx, "search-said/ses_limits") && !shown(cx, "search-standby"));
}
