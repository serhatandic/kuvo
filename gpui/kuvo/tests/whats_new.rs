//! What's New as someone meets it, against the stand-in box: the page by itself after a big release,
//! a note otherwise, never over what's being done, and the page's own rows and links.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::home::Home;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const BIG: &str = "## 0.8.0\n\nSome things have a new place.\n\n### Moved\n\n- Machines → Settings › Computers\n- Skills → Marketplace\n- Saved passwords → Settings › Vault: Bring them over there.\n- Usage → Insights\n- Tides → The Moon\n\nTabs are gone.\n\n### New\n\n- **Work Queue.** A list.\n\n### Also\n\n#### Bots\n\n- Pin them.\n";
const SMALL: &str = "## 0.8.2 - 2027-01-25\n\n### New\n\n- **Mute one chat.** Right-click it.\n\n## 0.8.1 - 2027-01-12\n\n### Also\n\n- Faster.\n";

fn page() -> Value {
    json!({ "due": { "page": true, "note": "New in Kuvo 0.8.0: some things have a new place" } })
}

fn note() -> Value {
    json!({ "due": { "page": false, "note": "New in Kuvo 0.8.2: Mute one chat" } })
}

/// The app as it opens in front, its box not read yet.
fn before_read(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(1500.)));
    cx.update(|window, _| window.activate_window());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn read(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = before_read(cx, stand_in);
    read(&workspace, cx);
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn area(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Area {
    workspace.read_with(cx, |workspace, _| workspace.area())
}

fn claims(stand_in: &StandIn) -> usize {
    stand_in.seen_at("POST", "kuvo/help/seen").len()
}

#[gpui::test]
fn after_a_big_release_the_page_is_open_once_and_back_returns(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, page());
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(area(&workspace, cx), Area::WhatsNew);
    assert!(shown(cx, "whats-new-0.8.0") && !shown(cx, "whats-new-note"));
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.unwrap().to_string()), "What’s New");
    assert_eq!(claims(&stand_in), 1);
    // The sidebar works beside it, and Back returns to where the window opened.
    cx.simulate_keystrokes("secondary-[");
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_landing()));
    read(&workspace, cx);
    assert_eq!((area(&workspace, cx), claims(&stand_in)), (Area::Sessions, 1), "never by itself again");
}

#[gpui::test]
fn a_small_release_is_a_note_for_eight_seconds_with_the_way_to_the_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(SMALL, note());
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(shown(cx, "whats-new-note"));
    cx.executor().advance_clock(std::time::Duration::from_millis(7_900));
    cx.run_until_parked();
    assert!(shown(cx, "whats-new-note"));
    click(cx, "whats-new-show");
    assert_eq!(area(&workspace, cx), Area::WhatsNew);
    assert!(!shown(cx, "whats-new-note"));

    stand_in.whats_new(SMALL, note());
    let (workspace, cx) = open(cx, stand_in);
    cx.executor().advance_clock(std::time::Duration::from_secs(9));
    cx.run_until_parked();
    assert!(!shown(cx, "whats-new-note"), "it goes by itself");
    assert_eq!(area(&workspace, cx), Area::Sessions);
}

#[gpui::test]
fn nothing_shows_when_nothing_is_due_and_help_has_the_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(SMALL, json!({}));
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!((area(&workspace, cx), claims(&stand_in)), (Area::Sessions, 0));
    assert!(!shown(cx, "whats-new-note"));
    click(cx, "column-more");
    click(cx, "menu-item-Help");
    assert!(!shown(cx, "menu-item-Changelog"));
    click(cx, "menu-item-What’s New");
    assert_eq!(area(&workspace, cx), Area::WhatsNew);
}

#[gpui::test]
fn a_page_never_comes_over_what_is_being_done(cx: &mut TestAppContext) {
    // Typing before the box answers.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, page());
    let (workspace, cx) = before_read(cx, stand_in.clone());
    cx.simulate_keystrokes("a");
    read(&workspace, cx);
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(shown(cx, "whats-new-note"), "a note says it instead");
    assert_eq!(claims(&stand_in), 1);
}

/// The app starts again on the conversation it had: `begins` is the one left open.
fn starts_on<'a>(cx: &'a mut TestAppContext, begins: &str) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let folder = tempfile::tempdir().unwrap().keep();
    let path = folder.join("desktop").join(kuvo::yours::FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({ "place": { "computers": { "nearest": { "session": begins } } } }).to_string()).unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, page());
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        kuvo::yours::init(Some(path), cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().unwrap();
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.update(|window, _| window.activate_window());
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    std::fs::remove_dir_all(folder).unwrap();
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some(begins));
    (workspace, cx)
}

#[gpui::test]
fn a_start_on_a_conversation_at_work_or_asking_is_a_note(cx: &mut TestAppContext) {
    for (session, what) in [("ses_signup", "at work"), ("ses_cms", "asking"), ("ses_limits", "asking to run a command")] {
        let (workspace, cx) = starts_on(cx, session);
        assert_eq!(area(&workspace, cx), Area::Sessions, "{what}");
        assert!(shown(cx, "whats-new-note"), "{what}");
    }
}

#[gpui::test]
fn a_start_on_a_quiet_conversation_opens_the_page_and_back_returns_to_it(cx: &mut TestAppContext) {
    let (workspace, cx) = starts_on(cx, "ses_dark");
    assert_eq!(area(&workspace, cx), Area::WhatsNew);
    cx.simulate_keystrokes("secondary-[");
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_dark"));
}

/// This computer's Kuvo took the new version while the app was open: the page is only for a start.
#[gpui::test]
fn a_release_that_comes_under_an_open_app_is_a_note(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(SMALL, json!({}));
    let (workspace, cx) = open(cx, stand_in.clone());
    stand_in.whats_new(BIG, page());
    workspace.update(cx, |workspace, cx| workspace.help_again(cx));
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(shown(cx, "whats-new-note"));
}

#[gpui::test]
fn it_waits_for_someone_to_be_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, page());
    let (workspace, cx) = before_read(cx, stand_in.clone());
    cx.deactivate_window();
    read(&workspace, cx);
    assert_eq!((area(&workspace, cx), claims(&stand_in)), (Area::Sessions, 0), "another app is in front");
    cx.update(|window, _| window.activate_window());
    workspace.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!((area(&workspace, cx), claims(&stand_in)), (Area::WhatsNew, 1));
}

/// Another window was told already: the box gives this one nothing, and nothing shows.
#[gpui::test]
fn the_second_window_shows_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, page());
    let (workspace, cx) = before_read(cx, stand_in.clone());
    cx.deactivate_window();
    read(&workspace, cx);
    BoxClient::new(stand_in.clone()).help_seen("0.8.0", "0.8.0").unwrap();
    cx.update(|window, _| window.activate_window());
    workspace.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(!shown(cx, "whats-new-note"));
}

#[gpui::test]
fn each_moved_row_opens_its_new_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.whats_new(BIG, json!({}));
    let (workspace, cx) = open(cx, stand_in);
    for (row, opens) in [(0, Area::Settings), (1, Area::Marketplace), (2, Area::Settings), (3, Area::Insights)] {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_whats_new(window, cx));
        cx.run_until_parked();
        click(cx, &format!("whats-new-0-moved-{row}"));
        assert_eq!(area(&workspace, cx), opens, "row {row}");
        cx.simulate_keystrokes("secondary-[");
        cx.run_until_parked();
        assert_eq!(area(&workspace, cx), Area::WhatsNew, "back from row {row}");
    }
    // A place only a newer Kuvo knows is said, and opens nothing.
    click(cx, "whats-new-0-moved-4");
    assert_eq!(area(&workspace, cx), Area::WhatsNew);
}

#[gpui::test]
fn the_page_marks_the_version_there_was_and_the_computer_behind(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let changelog = format!("## 0.8.3 - 2027-02-02\n\nNothing you’d notice.\n\n{SMALL}\n{BIG}");
    stand_in.whats_new(&changelog, json!({ "had": "0.8.1", "behind": "studio-mini still has 0.8.1. What’s new works there once it has updated." }));
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_whats_new(window, cx));
    cx.run_until_parked();
    let top = |cx: &mut VisualTestContext, selector: &str| bounds(cx, selector).unwrap_or_else(|| panic!("{selector}")).top();
    let order = ["whats-new-0.8.3", "whats-new-behind", "whats-new-0.8.2", "whats-new-had", "whats-new-0.8.1", "whats-new-0.8.0"].map(|selector| top(cx, selector));
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
}
