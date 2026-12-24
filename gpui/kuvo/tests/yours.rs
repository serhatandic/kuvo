//! Your settings as someone uses them, against the stand-in box: General and Notifications
//! open with their rows, each change does what it says at once and is kept in the
//! app's own settings file (read again as the app opens again), and the notifications this device
//! shows of what your computers tell go by them. Clicks go through the window; each test keeps its
//! settings in a folder of its own.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::Home;
use kuvo::area::Area;
use kuvo::notifications::{Act, Effects, Notifier, Post, Updating};
use kuvo::settings::{SettingsView, Side};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo::yours::editors::Editor;
use kuvo::yours::{self, Store};
use kuvo_box::BoxClient;
use kuvo_box::areas::Waiting;
use kuvo_box::notices::{SetupTold, Told};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

/// The app's settings file, in a folder of the test's own.
fn kept() -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("desktop").join(yours::FILE);
    (folder, path)
}

fn open<'a>(cx: &'a mut TestAppContext, path: &PathBuf) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    open_with(cx, path, StandIn::at(Replies::Never, NOW))
}

fn open_with<'a>(cx: &'a mut TestAppContext, path: &PathBuf, stand_in: StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let path = path.clone();
    cx.update(|cx| {
        yours::init(Some(path), cx);
        Theme::init(yours::appearance(Appearance::Light, cx), cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1800.)));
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

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// The settings on screen: your own in Settings, or a computer's under Computers › that computer.
fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| {
        let area = Area::Settings;
        workspace.area_view(area).and_then(|view| view.read(cx).settings().cloned())
    }).expect("Settings")
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

/// What the app would read as it opens again.
fn next_run(path: &PathBuf) -> yours::Yours {
    Store::read(Some(path.clone())).now().clone()
}

fn editors() -> Vec<Editor> {
    vec![Editor { id: "com.apple.TextEdit".into(), name: "TextEdit".into() }, Editor { id: "dev.zed.Zed".into(), name: "Zed".into() }]
}

#[gpui::test]
fn the_topics_open_with_their_rows_and_nothing_says_its_coming(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.side()), Side::Yours);
    assert_eq!(title(&workspace, cx).as_deref(), Some("General"));
    assert!(shown(cx, "row-editor"));
    click(cx, "setting-notifications");
    for row in ["row-notify-finished", "row-notify-needs-you", "row-notify-bots", "row-notify-plan-almost-out", "row-notify-sound"] {
        assert!(shown(cx, row), "{row}");
    }
    click(cx, "setting-general");
    assert!(shown(cx, "row-theme"));
    click(cx, "setting-updates");
    assert!(shown(cx, "row-kuvo") && shown(cx, "row-kuvo-versions"));
    // Nothing says it isn't in the app yet.
    assert!(!shown(cx, "settings-later") && !shown(cx, "setting-voice"));
}

#[gpui::test]
fn the_editor_picked_is_kept_and_names_files_open_button(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    let view = settings(&workspace, cx);
    view.update(cx, |view, cx| view.set_editors(editors(), cx));
    cx.run_until_parked();
    // Each file's own app until one's picked.
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-editor")).as_deref(), Some("Default text editor"));
    click(cx, "row-editor-menu");
    click(cx, "menu-item-TextEdit");
    assert_eq!(next_run(&path).general.editor.as_deref(), Some("com.apple.TextEdit"));
    // A file of this Mac's computer opens in it, from Files.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-alt-f");
    cx.run_until_parked();
    let root = kuvo::stand_in::git::website();
    click(cx, &format!("tree-{root}/README.md"));
    assert!(shown(cx, "file-open-in"));
    let named = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file().unwrap().read(cx).editor().map(|editor| editor.name.clone()));
    // (TextEdit is on every Mac.)
    assert_eq!(named.as_deref(), Some("TextEdit"));
    // Back to each file's own app: the button opens with it.
    cx.update(|_, cx| yours::change(yours::Change::Editor(None), cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file().unwrap().read(cx).editor().cloned()), None);
    assert!(shown(cx, "file-open-in"));
    assert_eq!(next_run(&path).general.editor, None);
}

#[gpui::test]
fn another_computers_file_has_no_open_button(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let path = path.clone();
    cx.update(|cx| {
        yours::init(Some(path), cx);
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_signup", window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-alt-f");
    cx.run_until_parked();
    let root = kuvo::stand_in::git::website();
    click(cx, &format!("tree-{root}/README.md"));
    assert!(shown(cx, "file-viewer") && !shown(cx, "file-open-in"));
}

/// Each kind of news is on or off, a click changes it and it's kept; plans' are for all your
/// computers. While the system doesn't let Kuvo notify you, the page says so first, and opens
/// where that's allowed.
#[gpui::test]
fn each_kind_of_notification_is_on_or_off_and_kept(cx: &mut TestAppContext) {
    use kuvo_box::notices::NoticeKind;
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    let on = || [NoticeKind::Finished, NoticeKind::NeedsYou, NoticeKind::Bots].map(|kind| next_run(&path).notifications.notifies(kind));
    assert_eq!(on(), [true, true, true]);
    click(cx, "row-notify-needs-you-switch");
    click(cx, "row-notify-bots-switch");
    assert_eq!(on(), [true, false, false]);
    click(cx, "row-notify-bots-switch");
    assert_eq!(on(), [true, false, true]);
    assert!(next_run(&path).notifications.sound);
    click(cx, "row-notify-sound-switch");
    assert!(!next_run(&path).notifications.sound);
    // Nothing about the system while it says nothing against it.
    assert!(!shown(cx, "row-notify-system"));
    settings(&workspace, cx).update(cx, |view, cx| view.set_notifications_refused(true, cx));
    cx.run_until_parked();
    let (system, first) = (bounds(cx, "row-notify-system").expect("why nothing notifies"), bounds(cx, "row-notify-finished").unwrap());
    assert!(system.bottom() < first.top());
    click(cx, "row-notify-system-allow");
    assert!(cx.opened_url().is_some_and(|url| url.starts_with("x-apple.systempreferences:com.apple.Notifications-Settings.extension")));
    settings(&workspace, cx).update(cx, |view, cx| view.set_notifications_refused(false, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "row-notify-system"));
}

#[gpui::test]
fn the_theme_picked_is_kept_and_the_next_run_opens_in_it(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (_workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-general");
    click(cx, "row-theme-menu");
    click(cx, "menu-item-Dark");
    assert!(cx.update(|_, cx| kuvo_ui::ActiveTheme::theme(cx).appearance.is_dark()));
    assert_eq!(next_run(&path).appearance.theme, Some(yours::Theme::Dark));
    // ⌘⇧L is kept too.
    cx.simulate_keystrokes("cmd-shift-l");
    cx.run_until_parked();
    assert_eq!(next_run(&path).appearance.theme, Some(yours::Theme::Light));
    // A Mac in dark mode still opens in your pick.
    cx.update(|_, cx| {
        yours::init(Some(path.clone()), cx);
        assert_eq!(yours::appearance(Appearance::Dark, cx), Appearance::Light);
    });
}

fn dark(cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| kuvo_ui::ActiveTheme::theme(cx).appearance.is_dark())
}

#[gpui::test]
fn system_follows_the_macs_light_and_dark_as_it_changes_and_a_pick_stops_it(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    // (GPUI's test windows can't be told the Mac changed from outside GPUI, so this goes from
    // what `follow_system`, called as each window opens in `main.rs`, calls: `system_changed`.)
    cx.update(|window, _| yours::follow_system(window));
    click(cx, "rail-settings");
    click(cx, "setting-general");
    // Nothing picked yet: System, the default.
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-theme")).as_deref(), Some("Follow System"));
    cx.update(|_, cx| yours::system_changed(Appearance::Dark, cx));
    assert!(dark(cx));
    cx.update(|_, cx| yours::system_changed(Appearance::Light, cx));
    assert!(!dark(cx));
    // Dark picked: the Mac turning light leaves it dark.
    click(cx, "row-theme-menu");
    click(cx, "menu-item-Dark");
    cx.update(|_, cx| yours::system_changed(Appearance::Light, cx));
    assert!(dark(cx));
    // System picked again: as the Mac is now (the test platform's light), and following it.
    click(cx, "row-theme-menu");
    click(cx, "menu-item-Follow System");
    assert!(!dark(cx));
    assert_eq!(next_run(&path).appearance.theme, Some(yours::Theme::System));
    cx.update(|_, cx| yours::system_changed(Appearance::Dark, cx));
    assert!(dark(cx));
    // The next run opens as the Mac is.
    cx.update(|_, cx| {
        yours::init(Some(path.clone()), cx);
        assert_eq!(yours::appearance(Appearance::Dark, cx), Appearance::Dark);
        assert_eq!(yours::appearance(Appearance::Light, cx), Appearance::Light);
    });
}

/// The theme every window is drawn in now.
fn theme_id(cx: &mut VisualTestContext) -> &'static str {
    cx.update(|_, cx| kuvo_ui::ActiveTheme::theme(cx).id)
}

fn point_at(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_mouse_move(at.center(), None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn a_theme_picked_for_light_and_for_dark_is_kept_and_the_next_run_opens_in_it(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-general");
    let view = settings(&workspace, cx);
    let shown_in = |row: &str, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.row_shown(row));
    assert_eq!(shown_in("row-themes", cx).as_deref(), Some("Kuvo Light, Kuvo Dark"));
    click(cx, "row-theme-menu");
    click(cx, "menu-item-Light");
    click(cx, "row-themes-light-menu");
    click(cx, "menu-item-Paper");
    assert_eq!(theme_id(cx), "paper");
    assert_eq!(shown_in("row-themes", cx).as_deref(), Some("Paper, Kuvo Dark"));
    // A dark theme picked while the app is light turns it dark, in the one picked.
    click(cx, "row-themes-dark-menu");
    click(cx, "menu-item-Dusk");
    assert_eq!(theme_id(cx), "dusk");
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-theme")).as_deref(), Some("Dark"));
    let kept: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!((&kept["appearance"]["theme"], &kept["appearance"]["lightTheme"], &kept["appearance"]["darkTheme"]), (&json!("dark"), &json!("paper"), &json!("dusk")));
    // ⌘⇧L turns it light, in Paper, not Kuvo Light.
    cx.simulate_keystrokes("cmd-shift-l");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "paper");
    // The next run opens in what was kept: as `main.rs` opens, your settings read before any
    // theme is (a fresh app has none), then the window's theme, on a Mac in dark mode.
    cx.update(|_, cx| {
        cx.remove_global::<kuvo_ui::ThemePicks>();
        cx.remove_global::<Theme>();
        yours::init(Some(path.clone()), cx);
        Theme::init(yours::appearance(Appearance::Dark, cx), cx);
    });
    assert_eq!(theme_id(cx), "paper");
    cx.simulate_keystrokes("cmd-shift-l");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "dusk");
}

#[gpui::test]
fn following_the_system_switches_between_the_themes_picked_for_light_and_dark(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    cx.update(|window, _| yours::follow_system(window));
    click(cx, "rail-settings");
    click(cx, "setting-general");
    // (Follow System: nothing picked yet.)
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.row_shown("row-theme")).as_deref(), Some("Follow System"));
    click(cx, "row-themes-light-menu");
    click(cx, "menu-item-High Contrast Light");
    click(cx, "row-themes-dark-menu");
    click(cx, "menu-item-High Contrast Dark");
    // Following the system (the test platform's light): a dark theme picked waits for the dark.
    assert_eq!(theme_id(cx), "high-contrast-light");
    assert!(next_run(&path).appearance.follows_system());
    cx.update(|_, cx| yours::system_changed(Appearance::Dark, cx));
    assert_eq!(theme_id(cx), "high-contrast-dark");
    cx.update(|_, cx| yours::system_changed(Appearance::Light, cx));
    assert_eq!(theme_id(cx), "high-contrast-light");
    cx.update(|_, cx| yours::system_changed(Appearance::Dark, cx));
    assert_eq!(theme_id(cx), "high-contrast-dark");
}

#[gpui::test]
fn pointing_at_a_theme_tries_it_at_once_and_only_picking_keeps_it(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-general");
    click(cx, "row-theme-menu");
    click(cx, "menu-item-Light");
    let view = settings(&workspace, cx);
    // The theme every window draws from is the one pointed at; nothing is kept.
    click(cx, "row-themes-light-menu");
    point_at(cx, "menu-item-Paper");
    assert_eq!(theme_id(cx), "paper");
    point_at(cx, "menu-item-High Contrast Light");
    assert_eq!(theme_id(cx), "high-contrast-light");
    assert_eq!(next_run(&path).appearance.light_theme, None);
    // Esc puts back the one picked.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "kuvo-light");
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-themes")).as_deref(), Some("Kuvo Light, Kuvo Dark"));
    // The keys try them too, and Return picks.
    click(cx, "row-themes-light-menu");
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "paper");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "paper");
    assert_eq!(next_run(&path).appearance.light_theme.as_deref(), Some("paper"));
    // A dark one tried from light shows; closing puts back the light one picked.
    click(cx, "row-themes-dark-menu");
    point_at(cx, "menu-item-Dusk");
    assert_eq!(theme_id(cx), "dusk");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(theme_id(cx), "paper");
    assert_eq!(next_run(&path).appearance.dark_theme, None);
}

#[gpui::test]
fn the_text_size_picked_resizes_the_text_at_once_and_the_next_run_opens_in_it(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-general");
    let view = settings(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-text-size")).as_deref(), Some("Default"));
    let row = |cx: &mut VisualTestContext| bounds(cx, "row-share-usage").expect("a row of two lines").size.height;
    let at_default = row(cx);
    click(cx, "row-text-size-menu");
    click(cx, "menu-item-Larger");
    assert_eq!(kuvo_ui::TypeSize::Body.size(), px(17.));
    assert_eq!(kuvo_ui::TypeSize::Small.size(), px(16.));
    assert!(row(cx) > at_default, "the row grows with its text");
    assert_eq!(view.read_with(cx, |view, _| view.row_shown("row-text-size")).as_deref(), Some("Larger"));
    assert_eq!(next_run(&path).appearance.text_size, yours::TextSize::Larger);
    click(cx, "row-text-size-menu");
    click(cx, "menu-item-Small");
    assert_eq!(kuvo_ui::TypeSize::Body.size(), px(13.));
    assert!(row(cx) < at_default);
    // The next run opens in the size picked.
    cx.update(|_, cx| {
        kuvo_ui::TextSize::set(kuvo_ui::TextSize::Default, cx);
        yours::init(Some(path.clone()), cx);
    });
    assert_eq!(kuvo_ui::TypeSize::Caption.size(), px(11.));
    assert_eq!(cx.update(|_, cx| kuvo_ui::TextSize::of(cx)), kuvo_ui::TextSize::Small);
}

#[gpui::test]
fn a_conversation_grows_at_a_larger_text_size(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    // (Short enough that the conversation scrolls.)
    cx.simulate_resize(size(px(1280.), px(480.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    let height = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| workspace.conversation().map(|conversation| conversation.read(cx).list().list_state().max_offset_for_scrollbar().y))
    };
    let before = height(&workspace, cx).expect("a conversation open");
    cx.update(|_, cx| yours::change(yours::Change::TextSize(yours::TextSize::Larger), cx));
    cx.run_until_parked();
    let after = height(&workspace, cx).unwrap();
    assert!(after > before, "the conversation scrolls further: {before:?} → {after:?}");
}

#[gpui::test]
fn a_settings_file_that_cant_be_read_opens_with_the_defaults(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    let (_workspace, cx) = open(cx, &path);
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    assert!(shown(cx, "row-notify-finished"));
    click(cx, "row-notify-sound-switch");
    assert!(!next_run(&path).notifications.sound, "a change writes a good file");
}

// MARK: Notifications

/// What the system was asked: the notifications posted, and the Dock's counts in turn.
#[derive(Default)]
struct Desk {
    posts: Vec<Post>,
    badges: Vec<usize>,
}

impl Desk {
    fn sounds(&self) -> usize {
        self.posts.iter().filter(|post| post.sound).count()
    }
}

fn notifier(cx: &mut TestAppContext) -> (Entity<Notifier>, Rc<RefCell<Desk>>) {
    let desk = Rc::new(RefCell::new(Desk::default()));
    let (badges, posts) = (desk.clone(), desk.clone());
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
    });
    let effects = Effects { badge: Box::new(move |count| badges.borrow_mut().badges.push(count)), post: Box::new(move |post, _, _| posts.borrow_mut().posts.push(post)), ..Effects::none() };
    let notifier = cx.new(|cx| Notifier::new(effects, cx));
    (notifier, desk)
}

/// What a computer told, as its box words it: a conversation's news (a finish, a bot's report, a
/// group chat's message) marked for the system's notifications only.
fn told(telling: bool, notices: &[(&str, &str, Option<&str>)]) -> Told {
    let notices: Vec<_> = notices
        .iter()
        .map(|(id, category, quiet)| {
            let mut data = json!({ "session": "ses_1" });
            if let Some(quiet) = quiet {
                data["quiet"] = json!(quiet);
            }
            if matches!(*category, "finished" | "report" | "message") {
                data["bell"] = json!("0");
            }
            json!({ "id": id, "at": 1, "notice": { "title": "Fixer", "subtitle": "kuvo-ai", "body": "Done: the tests pass.", "category": category, "data": data } })
        })
        .collect();
    serde_json::from_value(json!({ "telling": telling, "notices": notices })).unwrap()
}

#[gpui::test]
fn what_a_computer_tells_shows_once_and_none_from_before_the_app(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_old", "finished", None)]), cx));
    assert!(desk.borrow().posts.is_empty(), "told before the app was there");
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_old", "finished", None), ("ntc_1", "finished", None)]), cx));
    let shown = desk.borrow().posts.clone();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].title.as_str(), shown[0].body.as_str()), ("Fixer · kuvo-ai", "Done: the tests pass."));
    assert_eq!(desk.borrow().sounds(), 1);
    // Told again as it changes: nothing new, nothing more.
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_1", "finished", None)]), cx));
    assert_eq!(desk.borrow().posts.len(), 1);
    // What a goal needs of you, quietly: no sound.
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_1", "finished", None), ("ntc_2", "blocked", Some("1"))]), cx));
    assert_eq!((desk.borrow().posts.len(), desk.borrow().sounds()), (2, 1));
    // A computer whose news isn't told now (its bridge isn't running) shows none.
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", told(true, &[]), cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", told(false, &[("ntc_3", "question", None)]), cx));
    assert_eq!(desk.borrow().posts.len(), 2);
}

/// Your computers switching to a new release: the app follows the setup through another
/// computer for a while, whose copy of this Mac's news is older, then through this Mac again.
/// What was shown already isn't shown again (#5149).
#[gpui::test]
fn news_told_already_isnt_shown_again_when_an_older_copy_comes_between(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[]), cx));
    let all = [("ntc_1", "finished", None), ("ntc_2", "finished", None), ("ntc_3", "finished", None)];
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &all), cx));
    assert_eq!(desk.borrow().posts.len(), 3);
    // Through the other computer: its copy has only the first.
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &all[..1]), cx));
    // Back through this Mac, with one new.
    let mut now = all.to_vec();
    now.push(("ntc_4", "finished", None));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &now), cx));
    let shown = desk.borrow().posts.iter().map(|post| post.tag.split('|').next().unwrap_or_default().to_owned()).collect::<Vec<_>>();
    assert_eq!(shown, ["ntc_1", "ntc_2", "ntc_3", "ntc_4"]);
}

#[gpui::test]
fn your_notification_settings_decide_what_this_device_shows(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[]), cx));
    // Without a sound.
    cx.update(|cx| yours::change(yours::Change::Sound(false), cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_1", "permission", None)]), cx));
    assert_eq!((desk.borrow().posts.len(), desk.borrow().sounds()), (1, 0));
    // Finishes off: none of theirs; plan notices still follow the sender’s choice.
    cx.update(|cx| yours::change(yours::Change::Notify(kuvo_box::notices::NoticeKind::Finished, false), cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[("ntc_1", "permission", None), ("ntc_2", "finished", None), ("ntc_3", "usage", None)]), cx));
    let shown = desk.borrow().posts.clone();
    assert_eq!(shown.len(), 2);
    assert!(shown[1].tag.starts_with("ntc_3|"));
}

/// With the window in front, news of the very session it shows isn't posted: it's read there.
/// Any other session's is, and so is the same one's once you're in another app.
#[gpui::test]
fn news_of_the_session_in_front_of_you_isnt_posted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let workspace = cx.update(|window, cx| {
        window.activate_window();
        window.root::<Home>().flatten().unwrap().read(cx).workspace().clone()
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    hear(&stand_in, &notifier, cx);
    let mut all = Vec::new();
    let mut tell = |id: &str, category: &str, data: serde_json::Value, cx: &mut VisualTestContext| {
        all.push(json!({ "id": id, "at": all.len() + 1, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Fixer", "body": "Done.", "category": category, "data": data } }));
        stand_in.tell_notices(all.clone());
        hear(&stand_in, &notifier, cx);
        cx.shown_system_notifications().iter().any(|shown| shown.tag.split('|').next() == Some(id))
    };
    assert!(!tell("ntc_1", "finished", json!({ "session": "ses_signup" }), cx), "it's on screen");
    assert!(tell("ntc_2", "finished", json!({ "session": "ses_limits" }), cx), "another session's");
    // A plan's news waits in the bell while Kuvo is in front.
    assert!(!tell("ntc_3", "usage", json!({}), cx));
    // Somewhere else in Kuvo, it isn't on screen.
    click(cx, "rail-settings");
    assert!(tell("ntc_4", "question", json!({ "session": "ses_signup" }), cx));
    // A bot's own conversation and a group chat, the same.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    assert!(!tell("ntc_5", "report", json!({ "session": "ses_mira" }), cx));
    assert!(tell("ntc_6", "message", json!({ "open": "group:grp_launch" }), cx));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_group("grp_launch", window, cx));
    cx.run_until_parked();
    assert!(!tell("ntc_9", "message", json!({ "open": "group:grp_launch" }), cx));
    // In another app, everything notifies.
    cx.deactivate_window();
    assert!(tell("ntc_7", "message", json!({ "open": "group:grp_launch" }), cx) && tell("ntc_8", "usage", json!({}), cx));
}

/// Notifications by kind: a session finishing, a session needing you, and bots' and group chats'
/// news each notify you or don't. Newer versions of your skills are the bell's alone.
#[gpui::test]
fn each_kind_of_news_notifies_as_you_set_it(cx: &mut TestAppContext) {
    use kuvo_box::notices::NoticeKind;
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &[]), cx));
    cx.update(|cx| {
        yours::change(yours::Change::Notify(NoticeKind::NeedsYou, false), cx);
        yours::change(yours::Change::Notify(NoticeKind::Bots, false), cx);
    });
    let news = |n: usize| [(format!("ntc_q{n}"), "question"), (format!("ntc_f{n}"), "finished"), (format!("ntc_m{n}"), "message"), (format!("ntc_s{n}"), "skill-updates")];
    let posted = |n: usize, cx: &mut TestAppContext| {
        let news = news(n);
        let news: Vec<_> = news.iter().map(|(id, category)| (id.as_str(), *category, None)).collect();
        notifier.update(cx, |notifier, cx| notifier.take_notices("key_mac", told(true, &news), cx));
        desk.borrow_mut().posts.drain(..).map(|post| post.tag.split('|').next().unwrap_or_default().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(posted(1, cx), ["ntc_f1"]);
    cx.update(|cx| {
        yours::change(yours::Change::Notify(NoticeKind::NeedsYou, true), cx);
        yours::change(yours::Change::Notify(NoticeKind::Finished, false), cx);
    });
    assert_eq!(posted(2, cx), ["ntc_q2"]);
}

/// The setup's notices and its bell as its box says them now, handed on as the follow would.
fn hear(stand_in: &StandIn, notifier: &Entity<Notifier>, cx: &mut TestAppContext) {
    let told = serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    let keeper = BoxClient::new(stand_in.clone());
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, keeper, cx));
    cx.run_until_parked();
}

/// An agent's update in the bell, on the computer mini-local, as its box words it in `state`: it
/// names its computer in each; the new version is in its title alone.
fn update_row(id: &str, title: &str, (service, provider): (&str, &str), state: &str) -> serde_json::Value {
    let mut row = json!({ "id": id, "at": 1.0, "atWords": "2m ago", "atShort": "2m", "computer": "here", "computerName": "mini-local", "title": title, "detail": "mini-local",
                          "seen": false, "service": service, "provider": provider });
    let why = match state {
        "failed" => Some("The update could not be installed. Look in Settings › Updates."),
        "interrupted" => Some("The update was interrupted. Try again."),
        "away" => Some("It may be asleep or offline."),
        _ => None,
    };
    match state {
        "updating" => row["progress"] = json!({ "state": "updating", "title": "Updating…" }),
        "updated" => row["progress"] = json!({ "state": "updated", "title": "Updated" }),
        // (Nothing Kuvo can do about it: how to is its words.)
        "by hand" => row["detail"] = json!("mini-local · Update it with “brew upgrade agy”."),
        _ => row["action"] = json!({ "id": "update", "title": if why.is_some() { "Try Again" } else { "Update" }, "primary": false, "busy": "Updating…", "again": "Try Again" }),
    }
    if let Some(why) = why {
        row["detail"] = json!(format!("mini-local · {why}"));
    }
    row
}

/// An agent's update as the merged feed says it, for the system's notifications.
fn update_notice(id: &str, at: f64, title: &str, (service, provider): (&str, &str), also: serde_json::Value) -> serde_json::Value {
    let mut data = json!({ "notice": id, "pending": "1", "service": service, "provider": provider, "computerID": "here", "computerName": "mini-local" });
    data.as_object_mut().unwrap().extend(also.as_object().unwrap().clone());
    json!({ "id": id, "at": at, "computer": { "id": "here", "name": "mini-local" }, "notice": { "title": title, "body": "", "subtitle": "mini-local", "category": "update", "thread": format!("update:{service}"), "data": data } })
}

/// What needs you is listed in the window's bell and opens as a notification does; it stays until
/// it's answered, as its box says. With nothing told, and once it's answered, the bell says so.
#[gpui::test]
fn an_ask_is_in_the_bell_until_its_answered_and_opens_its_session(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let boxes = kuvo::home::stand_in_boxes(stand_in.clone());
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    click(cx, "notifications");
    assert!(shown(cx, "notifications-loading") && !shown(cx, "notifications-none"));
    let mut frame = stand_in.bell_frame();
    frame.as_object_mut().unwrap().remove("bell");
    notifier.update(cx, |n, cx| n.take_setup(serde_json::from_value(frame).unwrap(), BoxClient::new(stand_in.clone()), cx));
    cx.run_until_parked();
    assert!(shown(cx, "notifications-unavailable") && !shown(cx, "notifications-none"));
    click(cx, "notifications");
    stand_in.list_bell(vec![]);
    hear(&stand_in, &notifier, cx);
    click(cx, "notifications");
    assert!(shown(cx, "notifications-none"), "nothing told: it says so");
    assert!(!shown(cx, "notifications-dot") && !shown(cx, "notifications-count") && !shown(cx, "notifications-clear-all"));
    click(cx, "notifications");
    stand_in.tell_notices(vec![json!({ "id": "ntc_1", "at": 1, "computer": { "id": "here", "name": "This Mac" },
        "notice": { "title": "Signup form", "body": "May it run npm install?", "category": "permission", "data": { "session": "ses_signup", "request": "per_1" } } })]);
    stand_in.list_bell(vec![json!({ "id": "ntc_1", "at": 1, "computer": "here", "session": "ses_signup", "title": "Signup form", "detail": "May it run npm install?", "seen": false,
        "action": { "id": "open", "title": "Open" } })]);
    hear(&stand_in, &notifier, cx);
    assert_eq!(cx.shown_system_notifications().len(), 1, "its session isn’t the one on screen");
    assert!(shown(cx, "notifications-dot"));
    click(cx, "notifications");
    assert!(shown(cx, "notifications-notice-ntc_1") && !shown(cx, "notifications-none"));
    click(cx, "notice-open-ntc_1");
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_signup"));
    hear(&stand_in, &notifier, cx);
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    assert!(shown(cx, "notifications-notice-ntc_1"), "not answered: still there");
    // Answered: its box no longer says it.
    stand_in.tell_notices(Vec::new());
    stand_in.list_bell(Vec::new());
    hear(&stand_in, &notifier, cx);
    assert!(shown(cx, "notifications-none") && !shown(cx, "notifications-notice-ntc_1"));
}

#[gpui::test]
fn a_skill_updates_notice_opens_marketplace_skills(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.marketplace_sample(kuvo::stand_in::marketplace::Sample::InUse);
    stand_in.list_bell(vec![json!({
        "id": "ntc_skills", "at": 1.0, "atWords": "2m ago", "atShort": "2m", "computer": "here",
        "title": "Updates for 2 skills", "detail": "pr-checklist and second-skill",
        "open": "marketplace-skills", "seen": false, "action": { "id": "open", "title": "Open" }
    })]);
    let boxes = kuvo::home::stand_in_boxes(stand_in.clone());
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    hear(&stand_in, &notifier, cx);
    click(cx, "notifications");
    assert!(shown(cx, "notifications-notice-ntc_skills"));
    click(cx, "notice-open-ntc_skills");
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).half()), kuvo::marketplace::Half::Yours);
    // One that looked again at a pasted link opens on what it leads to.
    let link = kuvo::stand_in::marketplace::looks::SKILL;
    stand_in.list_bell(vec![json!({
        "id": "ntc_found", "at": 2.0, "atWords": "now", "atShort": "now", "computer": "here",
        "title": "Quiet UI is ready to add", "detail": "Kuvo found it. Nothing is added yet.",
        "open": format!("look:{link}"), "seen": false, "action": { "id": "open", "title": "Open" }
    })]);
    hear(&stand_in, &notifier, cx);
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    click(cx, "notice-open-ntc_found");
    assert!(shown(cx, "market-found"));
    assert!(stand_in.seen_at("POST", "kuvo/marketplace/look").iter().any(|seen| seen.body.as_ref().is_some_and(|body| body["text"] == link)));
}

/// The bell holds notices, not messages (#5307): a conversation's news, which the box marks
/// `bell: "0"`, is posted as a notification as before but never listed in the bell nor counted
/// on it; an agent's update is both.
#[gpui::test]
fn the_bell_holds_notices_and_a_conversations_news_is_a_notification_only(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let boxes = kuvo::home::stand_in_boxes(stand_in.clone());
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    cx.deactivate_window();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    hear(&stand_in, &notifier, cx);
    let news = |id: &str, at: u32, title: &str, body: &str, category: &str, session: &str| json!({ "id": id, "at": at, "computer": { "id": "here", "name": "This Mac" },
        "notice": { "title": title, "body": body, "category": category, "data": { "session": session, "bell": "0" } } });
    stand_in.tell_notices(vec![
        news("ntc_reply", 1, "Signup form", "Done: the tests pass.", "finished", "ses_signup"),
        news("ntc_bot", 2, "Mira", "The nightly build is green.", "report", "ses_mira"),
        update_notice("ntc_update", 3.0, "Codex 0.60 is available", ("codex", "codex-cli"), json!({ "update": "available", "action": "update" })),
    ]);
    stand_in.list_bell(vec![update_row("ntc_update", "Codex 0.60 is available", ("codex", "codex-cli"), "available")]);
    hear(&stand_in, &notifier, cx);
    // Each still posted as a notification, as before.
    let tags: Vec<String> = cx.shown_system_notifications().iter().map(|shown| shown.tag.to_string()).collect();
    assert_eq!(tags, ["ntc_reply||ses_signup", "ntc_bot||ses_mira", "ntc_update||"]);
    // The bell lists and counts the update alone.
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect::<Vec<_>>()), ["ntc_update"]);
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 1);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(shown(cx, "notifications-dot"));
    click(cx, "notifications");
    assert!(shown(cx, "notifications-notice-ntc_update"));
    assert!(!shown(cx, "notifications-notice-ntc_reply") && !shown(cx, "notifications-notice-ntc_bot"));
}

/// A box from before the bell's rows (this computer's until it switches, or once it went back): its
/// news is still posted, once, and no row is made up for it here; the bell lists the box's rows as
/// soon as it says them.
#[gpui::test]
fn a_box_from_before_the_bells_rows_still_has_its_news_posted(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    let stand_in = StandIn::at(Replies::Never, NOW);
    let keeper = BoxClient::new(stand_in.clone());
    let older = |notifier: &Entity<Notifier>, cx: &mut TestAppContext| {
        let mut frame = stand_in.bell_frame();
        for field in ["bell", "clearable"] {
            frame.as_object_mut().unwrap().remove(field);
        }
        let told = serde_json::from_value::<SetupTold>(frame).unwrap();
        notifier.update(cx, |notifier, cx| notifier.take_setup(told, keeper.clone(), cx));
    };
    let bell = |notifier: &Entity<Notifier>, cx: &mut TestAppContext| notifier.read_with(cx, |notifier, _| (notifier.in_kuvo().len(), notifier.bell_count(), notifier.unseen(), notifier.clearable()));
    older(&notifier, cx);
    stand_in.tell_notices(vec![update_notice("ntc_claude", 1.0, "Claude Code 2.1.336 is available", ("claude", "claude-code"), json!({ "update": "available", "action": "update" }))]);
    older(&notifier, cx);
    assert_eq!(desk.borrow().posts.len(), 1);
    assert_eq!(bell(&notifier, cx), (0, 0, 0, false));
    // Switched: its rows come with its next frame, and nothing is posted again.
    stand_in.list_bell(vec![update_row("ntc_claude", "Claude Code 2.1.336 is available", ("claude", "claude-code"), "available")]);
    hear(&stand_in, &notifier, cx);
    assert_eq!(bell(&notifier, cx), (1, 1, 1, true));
    // Gone back: no row stays that its box doesn't say.
    older(&notifier, cx);
    assert_eq!(bell(&notifier, cx), (0, 0, 0, false));
    assert_eq!(desk.borrow().posts.len(), 1);
}

/// An agent's update isn't a session's news: it shows in the bell and as a notification, whatever
/// "A session finishes" is set to.
#[gpui::test]
fn an_agents_update_shows_whatever_finished_sessions_are_set_to(cx: &mut TestAppContext) {
    use kuvo_box::notices::NoticeKind;
    let (notifier, desk) = notifier(cx);
    let stand_in = StandIn::at(Replies::Never, NOW);
    hear(&stand_in, &notifier, cx);
    cx.update(|cx| yours::change(yours::Change::Notify(NoticeKind::Finished, false), cx));
    stand_in.tell_notices(vec![
        json!({ "id": "ntc_reply", "at": 1, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Fixer", "body": "Done.", "category": "finished", "data": { "session": "ses_1", "bell": "0" } } }),
        update_notice("ntc_update", 2.0, "Claude Code 2.1 is available", ("claude", "claude-code"), json!({ "update": "available", "action": "update" })),
    ]);
    stand_in.list_bell(vec![update_row("ntc_update", "Claude Code 2.1 is available", ("claude", "claude-code"), "available")]);
    hear(&stand_in, &notifier, cx);
    let tags: Vec<String> = desk.borrow().posts.iter().map(|post| post.tag.clone()).collect();
    assert_eq!(tags, ["ntc_update||"]);
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect::<Vec<_>>()), ["ntc_update"]);
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 1);
}

/// The window over the stand-in box, in front, with its bell's notifier.
fn home_over<'a>(cx: &'a mut TestAppContext, stand_in: StandIn) -> (Entity<Notifier>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    (notifier, cx)
}

/// Three agents' updates as this Mac's box tells and lists them, newest first: Codex's done
/// on its own, for the bell alone; Claude Code's out, with Update; and Antigravity's, which Kuvo can't do.
fn tell_agents_updates(stand_in: &StandIn) {
    let (claude, codex, antigravity) = (("claude", "claude-code"), ("codex", "codex-cli"), ("antigravity", "antigravity"));
    stand_in.tell_notices(vec![
        update_notice("ntc_by_hand", 1.0, "Antigravity 1.1 is available", antigravity, json!({ "update": "available", "seen": "1", "system": "0" })),
        update_notice("ntc_out", 2.0, "Claude Code 2.4.2 is available", claude, json!({ "update": "available", "action": "update" })),
        update_notice("ntc_itself", 3.0, "Codex updated to 0.60.0", codex, json!({ "update": "updated", "updateState": "updated", "system": "0" })),
    ]);
    stand_in.list_bell(vec![
        update_row("ntc_itself", "Codex updated to 0.60.0", codex, "updated"),
        update_row("ntc_out", "Claude Code 2.4.2 is available", claude, "available"),
        update_row("ntc_by_hand", "Antigravity 1.1 is available", antigravity, "by hand"),
    ]);
}

/// The bell's notices look like what they're about (#5322): each agent's update by its mark, an
/// update that's out with Update, one the agent did itself as done, one Kuvo can't do with nothing
/// to click. What's out is a notification too; what the agent did itself is the bell's alone, as its box says.
#[gpui::test]
fn an_agents_update_is_drawn_by_its_mark_and_one_it_did_itself_isnt_a_notification(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.deactivate_window();
    hear(&stand_in, &notifier, cx);
    tell_agents_updates(&stand_in);
    hear(&stand_in, &notifier, cx);
    let tags: Vec<String> = cx.shown_system_notifications().iter().map(|shown| shown.tag.to_string()).collect();
    assert_eq!(tags, ["ntc_out||"]);
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 3);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    click(cx, "notifications");
    for id in ["ntc_out", "ntc_itself", "ntc_by_hand"] {
        assert!(shown(cx, &format!("notice-{id}-mark")), "{id} is drawn by its agent's mark");
        assert!(!shown(cx, &format!("notice-open-{id}")), "{id} has no Open");
    }
    assert!(shown(cx, "notice-update-ntc_out"));
    assert!(shown(cx, "notice-updated-ntc_itself") && !shown(cx, "notice-update-ntc_itself"));
    assert!(!shown(cx, "notice-update-ntc_by_hand") && !shown(cx, "notice-updated-ntc_by_hand"));
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.in_kuvo()[2].act.clone()), Act::Nothing);
    // Update is a button at a row's size, as other rows' buttons are, not a small text link.
    let update = bounds(cx, "notice-update-ntc_out").expect("Update");
    assert_eq!(update.size.height, kuvo_ui::ButtonSize::Row.height());
}

/// An update that was cut off (its computer started again meanwhile) says so and is offered again;
/// tried again, it says Updating…, but never for good: where its computer says nothing more, the
/// row goes back to what that computer last said, until its next word.
#[gpui::test]
fn an_interrupted_update_is_offered_again_and_never_says_updating_for_good(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let says = |state: &str| stand_in.list_bell(vec![update_row("ntc_claude", "Claude Code 2.1.336 is available", ("claude", "claude-code"), state)]);
    let row = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| (notifier.in_kuvo()[0].act.clone(), notifier.in_kuvo()[0].detail()));
    let interrupted = (Act::Update(Updating::Offered), "mini-local · The update was interrupted. Try again.".to_owned());
    says("updating");
    hear(&stand_in, &notifier, cx);
    click(cx, "notifications");
    assert!(shown(cx, "notice-updating-ntc_claude"));
    says("interrupted");
    hear(&stand_in, &notifier, cx);
    assert_eq!(row(&notifier, cx), interrupted);
    click(cx, "notice-update-ntc_claude");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);
    // Said again before it starts: still Updating….
    hear(&stand_in, &notifier, cx);
    assert!(shown(cx, "notice-updating-ntc_claude"));
    cx.executor().advance_clock(std::time::Duration::from_secs(15));
    cx.run_until_parked();
    assert_eq!(row(&notifier, cx), interrupted, "its computer said nothing more");
    assert!(shown(cx, "notice-update-ntc_claude") && !shown(cx, "notice-updating-ntc_claude"));
    click(cx, "notice-update-ntc_claude");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 2);
    says("updated");
    hear(&stand_in, &notifier, cx);
    assert!(shown(cx, "notice-updated-ntc_claude") && !shown(cx, "notice-updating-ntc_claude"));
}

/// Update runs on the computer whose notice it is; one this app can't reach now says so. An
/// older update with no destination offers no action.
#[gpui::test]
fn update_in_the_bell_asks_the_notices_own_computer(cx: &mut TestAppContext) {
    let (notifier, _desk) = notifier(cx);
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let keys = asked.clone();
    notifier.update(cx, |notifier, _| notifier.reach_with(move |key| {
        keys.borrow_mut().push(key.to_owned());
        None
    }));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut out = update_row("ntc_out", "Claude Code 2.4.2 is available", ("claude", "claude-code"), "available");
    (out["computer"], out["computerName"], out["detail"]) = (json!("key_devbox"), json!("devbox"), json!("devbox"));
    let older = json!({ "id": "ntc_older", "at": 1.0, "computer": "key_devbox", "computerName": "devbox", "title": "Antigravity 1.1 is available", "detail": "devbox", "seen": false, "action": { "id": "open", "title": "Open" } });
    stand_in.list_bell(vec![out, older]);
    hear(&stand_in, &notifier, cx);
    notifier.update(cx, |notifier, cx| notifier.update_in_kuvo("ntc_out", cx));
    assert_eq!(*asked.borrow(), ["key_devbox"]);
    let row = |at: usize, notifier: &Entity<Notifier>, cx: &mut TestAppContext| notifier.read_with(cx, |notifier, _| (notifier.in_kuvo()[at].act.clone(), notifier.in_kuvo()[at].detail()));
    assert_eq!(row(0, &notifier, cx), (Act::Update(Updating::Failed("Its computer can’t be reached now.".into())), "devbox · Its computer can’t be reached now.".to_owned()));
    assert_eq!(row(1, &notifier, cx), (Act::Nothing, "devbox".to_owned()));
}

/// An agent's update its computer keeps until it's seen (#5176), as the setup's notices tell it.
fn pending_update(at: f64, also: Option<(&str, f64)>) -> Told {
    let mut notices = vec![json!({ "id": "ntc_update_key_devbox_claude-available-2.1.332", "at": at, "notice": {
        "title": "Claude Code 2.1.332 is available", "body": "Update it from here, or it updates on its own tonight.", "subtitle": "devbox",
        "category": "update", "thread": "update:claude",
        "data": { "notice": "claude-available-2.1.332", "pending": "1", "service": "claude", "version": "2.1.332", "provider": "claude-code",
                  "update": "available", "action": "update", "computerID": "key_devbox", "computerName": "devbox" } } })];
    if let Some((id, at)) = also {
        notices.push(json!({ "id": id, "at": at, "notice": { "title": "Fixer", "category": "finished", "data": { "session": "ses_1", "bell": "0" } } }));
    }
    serde_json::from_value(json!({ "telling": true, "notices": notices })).unwrap()
}

/// An agent's update its computer keeps until seen is told even on the app's first read (it may
/// have waited days), once, by its id, named by its computer.
#[gpui::test]
fn an_agents_waiting_update_is_told_once_and_names_its_computer(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", pending_update(1.0, None), cx));
    let posts = desk.borrow().posts.clone();
    assert_eq!(posts.len(), 1, "shown on the first read");
    assert_eq!((posts[0].title.as_str(), posts[0].body.as_str()), ("Claude Code 2.1.332 is available", "devbox · Update it from here, or it updates on its own tonight."));
    // Told again, and again after news well over ten minutes newer: never shown twice.
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", pending_update(1.0, None), cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", pending_update(1.0, Some(("ntc_later", 1.0 + 2.0 * 3_600_000.0))), cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", pending_update(1.0, None), cx));
    assert_eq!(desk.borrow().posts.iter().filter(|post| post.title.starts_with("Claude Code")).count(), 1);
}

/// What the setup told: two agents' updates, a conversation's news that's never the bell's, and a
/// limit's warning.
fn told_notices() -> Vec<serde_json::Value> {
    let update = |id: &str, at: f64, title: &str, body: &str, service: &str, provider: &str| json!({ "id": id, "at": at, "computer": { "id": "here", "name": "This Mac" }, "notice": {
        "title": title, "body": body, "category": "update", "thread": format!("update:{service}"),
        "data": { "notice": id, "pending": "1", "service": service, "provider": provider, "update": "available", "action": "update", "computerID": "here", "computerName": "This Mac" } } });
    vec![
        update("ntc_claude", 1.0, "Claude Code 2.1.333 is available", "You have 2.1.323.", "claude", "claude-code"),
        update("ntc_codex", 2.0, "Codex 0.172.0 is available", "You have 0.169.0.", "codex", "codex-cli"),
        json!({ "id": "ntc_reply", "at": 3.0, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Fixer", "body": "Done.", "category": "finished", "data": { "session": "ses_1", "bell": "0" } } }),
        json!({ "id": "ntc_limit", "at": 4.0, "computer": { "id": "here", "name": "This Mac" }, "notice": { "title": "Claude is at 90% of its weekly limit", "body": "It resets Monday.", "category": "usage", "data": { "open": "usage:claude#mini-local||account-agents-claude-code" } } }),
    ]
}

/// The bell's rows for [`told_notices`], newest first, as the box words them.
fn told_rows() -> Vec<serde_json::Value> {
    let mut codex = update_row("ntc_codex", "Codex 0.172.0 is available", ("codex", "codex-cli"), "available");
    codex["at"] = json!(2.0);
    vec![
        json!({ "id": "ntc_limit", "at": 4.0, "computer": "here", "title": "Claude is at 90% of its weekly limit", "detail": "It resets Monday.", "open": "usage:claude#mini-local||account-agents-claude-code", "seen": false, "action": { "id": "open", "title": "Open" } }),
        codex,
        update_row("ntc_claude", "Claude Code 2.1.333 is available", ("claude", "claude-code"), "available"),
    ]
}

/// The bell a box keeps (#5382): opening it sees what it lists (the dot goes, on every computer)
/// but keeps every row; each agent's update has its Update, which runs on its computer; its rows
/// line up, the icon on its title's line; and Clear All takes them all away, for every computer.
#[gpui::test]
fn opening_the_bell_keeps_its_notices_and_clear_all_takes_them_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_agent_metadata("claude-code", json!({ "latestVersion": "2.1.333", "outdated": true, "updates": true }));
    stand_in.set_usage_sample(kuvo::stand_in::areas::UsageSample::CardsPlans);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(told_rows());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    hear(&stand_in, &notifier, cx);
    let ids = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect::<Vec<_>>());
    assert_eq!(ids(&notifier, cx), ["ntc_limit", "ntc_codex", "ntc_claude"], "in the box's order");
    assert!(shown(cx, "notifications-dot"));
    click(cx, "notifications");
    // Seen at once, on the box that keeps the bell: the dot goes, every row stays.
    assert_eq!(stand_in.bell_marks().0, ["ntc_claude", "ntc_codex", "ntc_limit"]);
    assert!(!shown(cx, "notifications-dot"));
    for id in ["ntc_claude", "ntc_codex", "ntc_limit"] {
        assert!(shown(cx, &format!("notifications-notice-{id}")), "{id} is still listed");
    }
    assert!(shown(cx, "notice-update-ntc_claude") && shown(cx, "notice-update-ntc_codex"));
    // The rows line up: each icon in one place, as far in as the heading's words, on its title's
    // line; and the count is the rows'.
    let icons: Vec<Bounds<Pixels>> = ["ntc_claude", "ntc_codex", "ntc_limit"].iter().map(|id| bounds(cx, &format!("notice-{id}-icon")).expect("its icon")).collect();
    let heading = bounds(cx, "notifications-title").expect("the heading");
    for (icon, id) in icons.iter().zip(["ntc_claude", "ntc_codex", "ntc_limit"]) {
        let row = bounds(cx, &format!("notice-{id}")).expect("its row");
        assert!((icon.left() - heading.left()).abs() <= px(2.), "{id}'s icon starts with the heading: {:?} vs {:?}", icon.left(), heading.left());
        assert!((icon.center().y - (row.center().y)).abs() <= px(1.), "{id}'s icon is beside both its lines");
    }
    // Every row's slot is as tall as its two lines, with one glyph centred in it at one size, an
    // agent's mark (Claude Code, Codex) or the info icon (the limit) alike.
    for (icon, id) in icons.iter().zip(["ntc_claude", "ntc_codex", "ntc_limit"]) {
        let glyph = bounds(cx, &format!("notice-{id}-glyph")).expect("its glyph");
        assert_eq!(glyph.left(), heading.left(), "{id}'s mark starts with the heading");
        assert!((icon.size.height - kuvo_ui::notice::listed_slot()).abs() <= px(1.), "{id}'s slot is as tall as its two lines");
        assert!((glyph.size.height - kuvo_ui::notice::LISTED_GLYPH.pixels()).abs() <= px(1.), "{id}'s glyph is the one size: {:?}", glyph.size);
        assert!((glyph.center() - icon.center()).x.abs() <= px(1.) && (glyph.center() - icon.center()).y.abs() <= px(1.), "{id}'s glyph is centred in its slot");
    }
    assert_eq!(icons[0].size.width, icons[2].size.width);
    assert!(shown(cx, "notifications-count"));
    // Closed and opened again (and the box saying the same, seen now): all still there.
    click(cx, "notifications");
    hear(&stand_in, &notifier, cx);
    assert!(!shown(cx, "notifications-dot"));
    click(cx, "notifications");
    assert_eq!(ids(&notifier, cx).len(), 3);
    // Update runs on its computer.
    click(cx, "notice-update-ntc_claude");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);
    assert!(shown(cx, "notice-updating-ntc_claude"));
    // Open on one: dismissed on the box, and gone with its next frame; the update under way stays
    // as it is.
    click(cx, "notice-open-ntc_limit");
    assert_eq!(stand_in.bell_marks().1, ["ntc_limit"]);
    hear(&stand_in, &notifier, cx);
    assert_eq!(ids(&notifier, cx), ["ntc_codex", "ntc_claude"]);
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    assert!(shown(cx, "notice-updating-ntc_claude") && !shown(cx, "notifications-dot"));
    // Clear All: every row goes, dismissed on the box for every computer, and stays gone.
    click(cx, "notifications-clear-all");
    assert_eq!(stand_in.bell_marks().1, ["ntc_claude", "ntc_codex", "ntc_limit"]);
    hear(&stand_in, &notifier, cx);
    assert!(ids(&notifier, cx).is_empty());
    assert!(!shown(cx, "notifications-clear-all") && !shown(cx, "notifications-dot"));
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    assert!(shown(cx, "notifications-none") && !shown(cx, "notifications-clear-all") && !shown(cx, "notifications-count"));
}

/// The bell's own rows as the box lists and words them (#5619), newest first: words this app
/// would never make, so what's drawn can only be the box's.
fn listed_bell() -> Vec<serde_json::Value> {
    vec![
        json!({ "id": "ntc_limit", "at": 4.0, "computer": "here", "title": "Claude is at 90% of its weekly limit", "detail": "As the box says it.", "seen": false, "open": "usage:claude#mini-local||account-agents-claude-code",
                "action": { "id": "open", "title": "Show Me" } }),
        json!({ "id": "ntc_claude", "at": 1.0, "computer": "here", "title": "Claude Code 2.1.333 is available", "detail": "This Mac · as the box says it", "seen": false,
                "service": "claude", "provider": "claude-code",
                "action": { "id": "update", "title": "Get It", "primary": true, "busy": "Getting it…", "again": "Once More" } }),
    ]
}

/// The bell a box lists and words (#5619): drawn as given, in its order, with its count and its
/// dot; nothing picked out, worded or counted here. Opening it tells the box what wasn't seen;
/// Update says it's under way in the box's words; Open and Clear All go as the box's next frame
/// says. (That a device's hidden kinds are left out by the box, `hide`, is the thin client's
/// conformance test, over the real line.)
#[gpui::test]
fn the_bell_draws_the_rows_its_box_lists_and_words_as_given(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_usage_sample(kuvo::stand_in::areas::UsageSample::CardsPlans);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(listed_bell());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let keeper = BoxClient::new(stand_in.clone());
    let frame = |stand_in: &StandIn| serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    let rows = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| (each.id.clone(), each.title.clone(), each.detail())).collect::<Vec<_>>());
    assert_eq!(rows(&notifier, cx), [
        ("ntc_limit".to_owned(), "Claude is at 90% of its weekly limit".to_owned(), "As the box says it.".to_owned()),
        ("ntc_claude".to_owned(), "Claude Code 2.1.333 is available".to_owned(), "This Mac · as the box says it".to_owned()),
    ]);
    assert_eq!(notifier.read_with(cx, |notifier, _| (notifier.bell_count(), notifier.unseen())), (2, 2));
    assert!(shown(cx, "notifications-dot"));
    click(cx, "notifications");
    // Opened: what wasn't seen is told seen; the dot goes, the rows stay.
    assert_eq!(stand_in.bell_marks().0, ["ntc_claude", "ntc_limit"]);
    assert!(!shown(cx, "notifications-dot"));
    assert!(shown(cx, "notice-ntc_claude-mark") && shown(cx, "notice-update-ntc_claude") && shown(cx, "notice-open-ntc_limit"));
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 0);
    // Update: it runs on its computer, and the row says so in the box's words for it.
    click(cx, "notice-update-ntc_claude");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);
    assert!(shown(cx, "notice-updating-ntc_claude"));
    // Open: dismissed on the box, and gone once its next frame says so.
    click(cx, "notice-open-ntc_limit");
    cx.run_until_parked();
    assert_eq!(stand_in.bell_marks().1, ["ntc_limit"]);
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    assert_eq!(rows(&notifier, cx).iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["ntc_claude"]);
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.bell_count()), 1);
    // Clear All: cleared on the box; its next frame lists nothing.
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    click(cx, "notifications-clear-all");
    cx.run_until_parked();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    assert!(rows(&notifier, cx).is_empty());
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.bell_count()), 0);
}

/// The bell a box words: each row says when it came, in the box's words; Update All, where the box
/// offers it, starts each of its rows as their own Update would; and Clear All is there only while
/// it would take something away: an ask stays until it's answered, an update at work until it ends.
#[gpui::test]
fn the_bell_says_when_each_came_updates_all_at_once_and_clear_all_leaves_what_isnt_over(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(vec![json!({ "id": "ntc_ask", "at": 5.0, "computer": { "id": "here", "name": "This Mac" },
        "notice": { "title": "Fixer asks", "body": "Which one?", "category": "question", "data": { "session": "ses_1", "request": "q_1" } } })]);
    let row = |id: &str, title: &str, provider: &str, at: &str, state: Option<&str>| {
        let mut row = json!({ "id": id, "at": 1.0, "computer": "here", "title": title, "detail": "This Mac · as the box says it", "atWords": at, "seen": true,
                              "service": "claude", "provider": provider, "computerName": "This Mac" });
        match state {
            Some(state) => row["progress"] = json!({ "state": state, "title": "As it goes" }),
            None => row["action"] = json!({ "id": "update", "title": "Update", "primary": true, "busy": "Updating…", "again": "Try Again" }),
        }
        row
    };
    let rows = |claude: Option<&str>, codex: Option<&str>| vec![
        json!({ "id": "ntc_ask", "at": 5.0, "computer": "here", "session": "ses_1", "title": "Fixer asks", "detail": "Which one?", "atWords": "just now", "seen": true, "action": { "id": "open", "title": "Open" } }),
        row("ntc_work", "Antigravity 1.1 is available", "antigravity", "2m ago", Some("updating")),
        row("ntc_claude", "Claude Code 2.1.340 is available", "claude-code", "13m ago", claude),
        row("ntc_codex", "Codex 0.175.0 is available", "codex-cli", "3h ago", codex),
        row("ntc_done", "Amp updated to 1.2", "amp-cli", "16h ago", Some("updated")),
    ];
    stand_in.list_bell(rows(None, None));
    stand_in.offer_update_all(Some(json!({ "title": "Two to get", "detail": "On This Mac", "button": "Get Both", "ids": ["ntc_claude", "ntc_codex"] })));
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let keeper = BoxClient::new(stand_in.clone());
    let frame = |stand_in: &StandIn| serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    // Each row's second line, then when it came, as the box says it.
    let lines = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.line()).collect::<Vec<_>>());
    assert_eq!(lines(&notifier, cx), [
        "Which one? · just now",
        "This Mac · as the box says it · 2m ago",
        "This Mac · as the box says it · 13m ago",
        "This Mac · as the box says it · 3h ago",
        "This Mac · as the box says it · 16h ago",
    ]);
    click(cx, "notifications");
    assert!(shown(cx, "notifications-update-all") && shown(cx, "notifications-clear-all"));
    // Update All: each of its rows updates on its computer, as its own Update would.
    click(cx, "notifications-update-all");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/codex-cli").len(), 1);
    assert!(!shown(cx, "notifications-update-all"), "nothing left to start");
    // The box says both are at work now, and offers no Update All.
    stand_in.list_bell(rows(Some("updating"), Some("updating")));
    stand_in.offer_update_all(None);
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    // Clear All: what's over goes; the ask and the three updates at work stay, and there's nothing
    // left for Clear All to take.
    click(cx, "notifications-clear-all");
    cx.run_until_parked();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    cx.run_until_parked();
    let ids = notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect::<Vec<_>>());
    assert_eq!(ids, ["ntc_ask", "ntc_work", "ntc_claude", "ntc_codex"]);
    assert_eq!(stand_in.bell_marks().1, ["ntc_done"]);
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    assert!(shown(cx, "notifications-notice-ntc_ask") && !shown(cx, "notifications-clear-all"));
}

/// A bell row with news is never more than two lines: its line cut with "…" before when it came, which is
/// never cut; and its agent's mark is beside both lines, at the one size every row's icon is.
#[gpui::test]
fn a_bell_row_is_two_lines_its_time_whole_beside_its_agents_mark(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(vec![json!({ "id": "ntc_agy", "at": 1.0, "computer": "here", "title": "Antigravity updated to 1.0.106", "atWords": "16h ago", "seen": true,
        "detail": "Serhat MacBook Pro · It was 1.0.104, and before that 1.0.99, as the box says it at length", "service": "antigravity", "provider": "antigravity",
        "progress": { "state": "updated", "title": "Updated" } })]);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let keeper = BoxClient::new(stand_in.clone());
    let told = serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(told, keeper, cx));
    cx.run_until_parked();
    click(cx, "notifications");
    let row = bounds(cx, "notice-ntc_agy").expect("its row");
    let two_lines = kuvo_ui::TypeSize::Small.line_height() + px(1.) + kuvo_ui::TypeSize::Caption.line_height();
    assert!(row.size.height <= two_lines + px(14.) + px(1.), "two lines and its padding, no more: {:?}", row.size.height);
    let at = bounds(cx, "notice-ntc_agy-at").expect("when it came");
    let done = bounds(cx, "notice-updated-ntc_agy").expect("its check");
    assert!(at.right() <= done.left() && at.top() >= row.top() + px(7.) + kuvo_ui::TypeSize::Small.line_height(), "on its second line, whole, before its check: {at:?}");
    let mark = bounds(cx, "notice-ntc_agy-mark").expect("its mark");
    assert!((mark.size.height - kuvo_ui::notice::LISTED_GLYPH.pixels()).abs() <= px(1.) && (mark.center().y - row.center().y).abs() <= px(1.), "beside both lines: {mark:?} {row:?}");
}

/// An update row the box words, for an agent the stand-in doesn't have: Update there fails.
fn listed_update(detail: &str, title: &str, primary: bool) -> serde_json::Value {
    json!({ "id": "ntc_none", "at": 1.0, "computer": "here", "title": "Nonesuch 2.0 is available", "detail": detail, "seen": true,
            "service": "codex", "provider": "nonesuch", "computerName": "This Mac",
            "action": { "id": "update", "title": title, "primary": primary, "busy": "Updating…", "again": "Try Again" } })
}

/// Update from a bell the box words (#5619): a request that fails says why after its computer's
/// name, as the box leads its own reasons, and offers it again; whatever the box says of the row
/// next is the row's, even where its button does the same.
#[gpui::test]
fn a_failed_update_from_the_bell_names_its_computer_and_gives_way_to_the_boxs_next_word(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(vec![listed_update("This Mac · You have 1.0.", "Update", true)]);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let keeper = BoxClient::new(stand_in.clone());
    let frame = |stand_in: &StandIn| serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    notifier.update(cx, |notifier, cx| notifier.update_in_kuvo("ntc_none", cx));
    cx.run_until_parked();
    let row = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().find(|each| each.id == "ntc_none").map(|each| (each.detail(), each.act.clone())));
    let (detail, act) = row(&notifier, cx).expect("the row");
    assert!(detail.starts_with("This Mac · ") && matches!(act, Act::Update(Updating::Failed(_))), "{detail} {act:?}");
    // The same frame again: what this app said stays.
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    assert!(row(&notifier, cx).unwrap().0.starts_with("This Mac · No such agent"));
    // The box says something else of it (its computer away), with a button that does the same.
    stand_in.list_bell(vec![listed_update("This Mac · It may be asleep or offline.", "Try Again", false)]);
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
    assert_eq!(row(&notifier, cx), Some(("This Mac · It may be asleep or offline.".to_owned(), Act::Update(Updating::Offered))));
}

/// A row that comes while the bell's being told seen has its dot (#5619): only what was told seen
/// waits for the box to mark it.
#[gpui::test]
fn a_row_that_comes_while_seen_is_told_has_its_dot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(listed_bell());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let keeper = BoxClient::new(stand_in.clone());
    let frame = |stand_in: &StandIn| serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| {
        notifier.take_setup(frame(&stand_in), keeper.clone(), cx);
        notifier.seen(cx);
        assert_eq!(notifier.unseen(), 0, "told seen: no dot");
        // Before the box has marked them: a new row, not seen.
        let mut rows = listed_bell();
        rows.insert(0, json!({ "id": "ntc_new", "at": 5.0, "computer": "here", "title": "Fixer asks", "detail": "Which one?", "seen": false, "action": { "id": "open", "title": "Open" } }));
        let mut told = serde_json::from_value::<SetupTold>(stand_in.bell_frame()).unwrap();
        told.unseen_count = Some(3);
        told.bell_count = Some(3);
        told.bell = Some(rows.into_iter().map(|row| serde_json::from_value(row).unwrap()).collect());
        notifier.take_setup(told, keeper.clone(), cx);
        assert_eq!(notifier.unseen(), 1, "the new row's dot");
    });
}

/// An agent's update in the bell says where its computer has got to (#5534): "Updating…" from
/// the moment Update is clicked, through the box's frames that still say it's out, until the box
/// says it's updated; never a row with nothing on its right. It names its computer in every state,
/// and the updated row doesn't say again the version its title says. One started from another
/// app says "Updating…" here too, and one that couldn't says why, with Try Again.
#[gpui::test]
fn an_update_row_says_where_its_computer_has_got_to_and_is_never_blank(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    // The box's bell is this row now, and its frame says so.
    let take = |state: &str, notifier: &Entity<Notifier>, cx: &mut VisualTestContext| {
        let title = if state == "updated" { "Claude Code updated to 2.1.336" } else { "Claude Code 2.1.336 is available" };
        stand_in.list_bell(vec![update_row("ntc_claude", title, ("claude", "claude-code"), state)]);
        hear(&stand_in, notifier, cx);
    };
    let row = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| {
        let each = notifier.in_kuvo().iter().find(|each| each.id == "ntc_claude").cloned().expect("the row");
        (each.act.clone(), each.detail())
    });
    take("available", &notifier, cx);
    click(cx, "notifications");
    assert_eq!(row(&notifier, cx), (Act::Update(Updating::Offered), "mini-local".to_owned()));
    click(cx, "notice-update-ntc_claude");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);
    assert!(shown(cx, "notice-updating-ntc_claude"));
    // A frame from before the box started it still says it's out: the row still says Updating….
    take("available", &notifier, cx);
    assert!(shown(cx, "notice-updating-ntc_claude"), "still Updating… while the box catches up");
    take("updating", &notifier, cx);
    assert!(shown(cx, "notice-updating-ntc_claude"), "Updating… as the box says");
    assert_eq!(row(&notifier, cx), (Act::Update(Updating::Started), "mini-local".to_owned()));
    // Its box's word stands: nothing here changes it later.
    cx.executor().advance_clock(std::time::Duration::from_secs(30));
    cx.run_until_parked();
    assert!(shown(cx, "notice-updating-ntc_claude"));
    take("updated", &notifier, cx);
    assert!(shown(cx, "notice-updated-ntc_claude") && !shown(cx, "notice-updating-ntc_claude"));
    assert_eq!(row(&notifier, cx), (Act::Update(Updating::Done), "mini-local".to_owned()));
    cx.executor().advance_clock(std::time::Duration::from_secs(30));
    cx.run_until_parked();
    assert!(shown(cx, "notice-updated-ntc_claude"), "still Updated");
    // Started from another app: Updating… here too, then why it couldn't, with Try Again.
    take("updating", &notifier, cx);
    assert!(shown(cx, "notice-updating-ntc_claude"));
    take("failed", &notifier, cx);
    assert_eq!(row(&notifier, cx).1, "mini-local · The update could not be installed. Look in Settings › Updates.");
    assert!(shown(cx, "notice-update-ntc_claude"), "Try Again");
}

/// An update row holds only what this app said of its own (#5545): a failure its computer
/// reported, or its computer being away, gives way to whatever that computer says next; a quick
/// failure ends Updating… the moment its computer says so, not seconds later; and a failure this
/// app caused (Update that never reached the computer) stays until that computer says more.
#[gpui::test]
fn an_update_row_holds_only_what_this_app_said_and_ends_as_its_computer_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let take = |state: &str, notifier: &Entity<Notifier>, cx: &mut VisualTestContext| {
        stand_in.list_bell(vec![update_row("ntc_claude", "Claude Code 2.1.336 is available", ("claude", "claude-code"), state)]);
        hear(&stand_in, notifier, cx);
    };
    // What the row does, its second line, and its button as its box words it.
    let row = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| notifier.read_with(cx, |notifier, _| {
        let each = notifier.in_kuvo().iter().find(|each| each.id == "ntc_claude").expect("the row");
        (each.act.clone(), each.detail(), each.words.button.clone().unwrap_or_default())
    });
    let offered = |detail: &str, button: &str| (Act::Update(Updating::Offered), detail.to_owned(), button.to_owned());
    let failed = || offered("mini-local · The update could not be installed. Look in Settings › Updates.", "Try Again");
    take("failed", &notifier, cx);
    click(cx, "notifications");
    assert_eq!(row(&notifier, cx), failed());
    // Its computer says it's available again: Update, its failure gone.
    take("available", &notifier, cx);
    assert_eq!(row(&notifier, cx), offered("mini-local", "Update"), "the box's failure doesn't stick");
    // Away, then back: Try Again while away, Update once it's back.
    take("away", &notifier, cx);
    assert_eq!(row(&notifier, cx), offered("mini-local · It may be asleep or offline.", "Try Again"));
    take("available", &notifier, cx);
    assert_eq!(row(&notifier, cx), offered("mini-local", "Update"), "away doesn't stick");
    // A quick failure: Updating… ends as its computer says it failed, with no time passing.
    click(cx, "notice-update-ntc_claude");
    assert_eq!(row(&notifier, cx).0, Act::Update(Updating::Started));
    take("failed", &notifier, cx);
    assert_eq!(row(&notifier, cx), failed(), "ended at once");
    assert!(shown(cx, "notice-update-ntc_claude") && !shown(cx, "notice-updating-ntc_claude"), "Try Again");
    // Try Again on it: its computer's old failure, said again before it starts, is still Updating….
    click(cx, "notice-update-ntc_claude");
    take("failed", &notifier, cx);
    assert_eq!(row(&notifier, cx).0, Act::Update(Updating::Started), "Updating… while the box catches up");
    take("updating", &notifier, cx);
    take("available", &notifier, cx);
    assert_eq!(row(&notifier, cx), offered("mini-local", "Update"));
    // This app's own failure (its computer not reached) stays while its computer says the same,
    // and gives way to its next word.
    notifier.update(cx, |notifier, _| notifier.reach_with(|_| None));
    click(cx, "notice-update-ntc_claude");
    let unreached = Act::Update(Updating::Failed("Its computer can’t be reached now.".into()));
    assert_eq!(row(&notifier, cx).0, unreached);
    take("available", &notifier, cx);
    assert_eq!(row(&notifier, cx).0, unreached, "held while its computer says the same");
    take("updating", &notifier, cx);
    assert_eq!(row(&notifier, cx).0, Act::Update(Updating::Started), "its computer's next word");
}

/// An older app's one switch, off, still means none of a session's news, for each kind not set
/// since; and a kind a newer app writes that this one can't read is as that switch says.
#[test]
fn the_older_one_switch_reads_as_each_kind_until_one_is_set() {
    use kuvo_box::notices::NoticeKind;
    let read = |page| serde_json::from_value::<yours::Notifications>(page).unwrap();
    let older = read(json!({ "sessions": false, "sound": true, "dock": true }));
    assert!([NoticeKind::Finished, NoticeKind::NeedsYou, NoticeKind::Bots].iter().all(|kind| !older.notifies(*kind)));
    assert!(read(json!({ "sessions": false, "needsYou": "background" })).notifies(NoticeKind::NeedsYou));
    assert!(read(json!({})).notifies(NoticeKind::Bots) && read(json!({ "finished": "sometimes" })).notifies(NoticeKind::Finished));
}


/// General's Send with is kept, and read back.
#[test]
fn the_send_key_is_kept() {
    let (_folder, path) = kept();
    let mut store = yours::Store::read(Some(path.clone()));
    assert_eq!(store.now().general.send_with, yours::SendWith::Return);
    store.change(yours::Change::SendWith(yours::SendWith::CommandReturn));
    let again = yours::Store::read(Some(path));
    assert_eq!(again.now().general.send_with, yours::SendWith::CommandReturn);
}

/// A file from before the Dotted background switch went still loads, and keeps its other settings.
#[test]
fn an_old_plain_background_key_is_ignored() {
    let (_folder, path) = kept();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"appearance":{"plainBackground":true,"textSize":"large"},"general":{"sendWith":"commandReturn"}}"#).unwrap();
    let store = yours::Store::read(Some(path));
    assert_eq!(store.now().general.send_with, yours::SendWith::CommandReturn);
}

#[gpui::test]
fn a_computer_back_after_a_drop_shows_what_it_told_meanwhile(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", told(true, &[("ntc_old", "finished", None)]), cx));
    // It drops off (not reached for a while), and comes back with news told meanwhile.
    notifier.update(cx, |notifier, cx| notifier.follow(None, cx));
    notifier.update(cx, |notifier, cx| notifier.take_notices("key_devbox", told(true, &[("ntc_old", "finished", None), ("ntc_1", "question", None)]), cx));
    let posts = desk.borrow().posts.clone();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].tag.starts_with("ntc_1|key_devbox|"));
}

#[gpui::test]
fn the_dock_counts_what_waits_on_every_computer(cx: &mut TestAppContext) {
    let (notifier, desk) = notifier(cx);
    notifier.update(cx, |notifier, cx| notifier.take_waiting("key_mac", Waiting { sessions: 2, bots: 1, queue: 4, ..Waiting::default() }, cx));
    notifier.update(cx, |notifier, cx| notifier.take_waiting("key_devbox", Waiting { sessions: 1, bots: 0, queue: 0, ..Waiting::default() }, cx));
    assert_eq!(desk.borrow().badges.last(), Some(&4));
    // Unchanged, the Dock isn't asked again.
    let asked = desk.borrow().badges.len();
    notifier.update(cx, |notifier, cx| notifier.take_waiting("key_devbox", Waiting { sessions: 1, bots: 0, queue: 2, ..Waiting::default() }, cx));
    assert_eq!(desk.borrow().badges.len(), asked);
}

#[gpui::test]
fn clicking_a_notification_opens_its_computer_at_its_session(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    cx.deactivate_window();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    let mut news = told(true, &[]);
    notifier.update(cx, |notifier, cx| notifier.take_notices("", news.clone(), cx));
    news = serde_json::from_value(json!({ "telling": true, "notices": [{ "id": "ntc_1", "at": 1, "notice": { "title": "Signup form", "body": "Done.", "category": "finished", "data": { "session": "ses_signup" } } }] })).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_notices("", news, cx));
    assert_eq!(cx.shown_system_notifications().len(), 1);
    // (Where it opens is in its tag: a click after a restart finds it too.)
    let tag = cx.shown_system_notifications()[0].tag.to_string();
    assert_eq!(tag, "ntc_1||ses_signup");
    notifier.update(cx, |notifier, cx| notifier.clicked(&tag, cx));
    cx.run_until_parked();
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_signup"));
}

/// Share anonymous usage is the window's computer's switch for all your computers
/// (`kuvo/analytics`), not this app's own.
#[gpui::test]
fn privacy_shares_anonymous_usage_through_the_windows_computer(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_with(cx, &path, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "setting-general");
    assert!(shown(cx, "row-share-usage") && shown(cx, "row-share-usage-undo"), "with what Kuvo sends, one press away");
    assert!(!stand_in.seen_at("GET", "kuvo/analytics").is_empty());
    click(cx, "row-share-usage-switch");
    assert_eq!(stand_in.seen_at("PUT", "kuvo/analytics").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>(), vec![json!({ "enabled": false })]);
    // Turned off, it says so as the box answers; on again the same way.
    click(cx, "row-share-usage-switch");
    assert_eq!(stand_in.seen_at("PUT", "kuvo/analytics").last().and_then(|seen| seen.body.clone()), Some(json!({ "enabled": true })));
}

/// Whether agents use the Work Queue is in the queue's own ⋯ menu, for all your computers
/// (`useWorkQueue` in `kuvo/work-queue/preferences`), and a search in Settings says so.
#[gpui::test]
fn agents_use_the_work_queue_from_its_menu(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_with(cx, &path, stand_in.clone());
    click(cx, "rail-queue");
    let told = |stand_in: &StandIn| stand_in.seen_at("PATCH", "kuvo/work-queue/preferences").into_iter().filter_map(|seen| seen.body).filter(|body| body.get("useWorkQueue").is_some()).collect::<Vec<_>>();
    click(cx, "queue-more");
    click(cx, "menu-item-Agents Use the Work Queue");
    assert_eq!(told(&stand_in), vec![json!({ "useWorkQueue": false })]);
    assert!(!stand_in.uses_work_queue());
    click(cx, "queue-more");
    click(cx, "menu-item-Agents Use the Work Queue");
    assert_eq!(told(&stand_in).last(), Some(&json!({ "useWorkQueue": true })));
    assert!(stand_in.uses_work_queue());
    click(cx, "rail-settings");
    click(cx, "setting-agents");
    assert!(!shown(cx, "row-use-work-queue"));
    click(cx, "settings-search");
    cx.simulate_input("work queue");
    cx.run_until_parked();
    assert!(shown(cx, "found-use-work-queue"));
}

/// Its note not shown yet, nothing is sent; the row is its switch, title and line alone, with no
/// hint under it.
#[gpui::test]
fn privacy_shows_no_hint_while_the_usage_note_is_unshown(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (_workspace, cx) = open_with(cx, &path, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "setting-general");
    assert!(shown(cx, "row-share-usage") && shown(cx, "row-share-usage-switch"));
    assert!(!shown(cx, "row-share-usage-why"), "no hint under the switch");
}

#[gpui::test]
fn a_side_panel_first_opens_on_the_tab_last_open_anywhere(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    let first = |workspace: &gpui::Entity<Workspace>, session: &str, cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
        cx.run_until_parked();
        if !workspace.read_with(cx, |workspace, _| workspace.is_panel_open()) {
            cx.simulate_keystrokes("cmd-alt-0");
            cx.run_until_parked();
        }
        workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()))
    };
    assert_eq!(first(&workspace, "ses_signup", cx), Some(kuvo::panel::Kind::New), "nothing was open before");
    workspace.update(cx, |workspace, cx| workspace.show_panel(kuvo::panel::Kind::Files, cx));
    assert_eq!(first(&workspace, "ses_limits", cx), Some(kuvo::panel::Kind::Files));
    // One that has to be made isn't made again by itself.
    workspace.update(cx, |workspace, cx| workspace.show_panel(kuvo::panel::Kind::SideChat(None), cx));
    cx.run_until_parked();
    let place = |path: &PathBuf| yours::Store::read(Some(path.clone())).place();
    assert_eq!(place(&path).panel, yours::PanelTab::Files, "for the next run too");
    // A conversation opened before stays on the tab it was left on.
    workspace.update(cx, |workspace, cx| workspace.show_panel(kuvo::panel::Kind::Changes, cx));
    assert_eq!(first(&workspace, "ses_signup", cx), Some(kuvo::panel::Kind::Files));
}

/// One sample action per card, including the labels produced by folding bindings.
#[gpui::test]
fn keyboard_card_words(cx: &mut TestAppContext) {
    use kuvo::settings::{keyboard, shortcuts};
    let (_folder, path) = kept();
    let (_workspace, cx) = open(cx, &path);
    let groups = cx.update(|_, cx| keyboard::groups(&shortcuts::read(cx), ""));
    for (action, card, label, place) in [
        ("kuvo::ToggleSidebar", "General", "Show or hide the sidebar", None),
        ("area::ShowSettings", "Going places", "Open Settings", None),
        ("composer::ListPick", "Writing a message", "Choose suggestion", Some("Suggestions open")),
        ("composer::TakeSuggestion", "Writing a message", "Write what’s suggested", Some("Next message suggested")),
        ("model_picker::Row3", "Model picker", "Pick row 1–9", None),
        ("model_picker::Previous", "Model picker", "Previous / next model", None),
        ("conversation::Find", "Sidebar & sessions", "Find in conversation", None),
        ("session_menu::RenameSession", "Sidebar & sessions", "Rename session", Some("Outside text fields")),
        ("queue_item_page::FindItems", "Work Queue", "Search items", Some("The item list")),
        ("changes::Commit", "Changes & Files", "Commit changes", None),
    ] {
        let (area, title) = shortcuts::title(action).unwrap();
        assert_eq!(area, card, "{action}");
        let group = groups.iter().find(|group| group.title == card).unwrap();
        assert!(group.rows.iter().any(|row| row.matches(&title.to_lowercase())
            && row.title == label && row.place.as_deref() == place), "{action}: {group:?}");
    }
}

#[gpui::test]
fn shortcuts_come_from_the_running_keymap_and_can_be_searched(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    use kuvo::settings::{keyboard::Keys, shortcuts::title};
    let shortcuts = cx.update(|_, cx| {
        let shortcuts = kuvo::settings::shortcuts::read(cx);
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        // Compare in registration order, including repeated bindings.
        let mut rows = shortcuts.iter();
        for binding in keymap.bindings().filter(|binding| !gpui::is_no_action(binding.action())) {
            let name = binding.action().name();
            let (area, title) = kuvo::settings::shortcuts::title(name).unwrap_or_else(|| panic!("Add plain words for bound action {name}"));
            if kuvo::settings::shortcuts::standard(name) { continue; }
            let keys = binding.keystrokes().iter().map(|key| kuvo::settings::shortcuts::glyphs(key.inner())).collect::<Vec<_>>().join(" ");
            let context = binding.predicate().map(|predicate| predicate.to_string()).unwrap_or_default();
            let row = rows.next().unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!((row.area.as_str(), row.title.as_str(), &row.keys, &row.context), (area, title, &keys, &context), "{name}");
        }
        assert!(rows.next().is_none(), "extra shortcut");
        shortcuts
    });
    assert!(shortcuts.iter().all(|row| kuvo::settings::keyboard::is_group(&row.area)), "{shortcuts:?}");
    // Keys as a Mac's menus write them (#5210): glyphs, never a word for a key that has one, and
    // never a glyph that reads as an icon.
    let stroke = |keys: &'static str| kuvo::settings::shortcuts::glyphs(&gpui::Keystroke::parse(keys).unwrap());
    assert_eq!([stroke("cmd-enter"), stroke("enter"), stroke("escape"), stroke("cmd-shift-k"), stroke("alt-left")], ["⌘↩", "↩", "esc", "⇧⌘K", "⌥←"]);
    assert!(shortcuts.iter().all(|row| !row.keys.contains("enter") && !row.keys.contains('⎋') && !row.keys.contains('⏎')), "{shortcuts:?}");
    // Identify cards by representative actions. Their labels can change.
    let groups = kuvo::settings::keyboard::groups(&shortcuts, "");
    let cards = ["kuvo::ToggleSidebar", "area::ShowSettings", "composer::ListPick", "model_picker::Row3",
        "session_menu::RenameSession", "search::Next", "queue_item_page::FindItems", "changes::Commit"];
    assert_eq!(groups.iter().map(|group| group.title.as_str()).collect::<Vec<_>>(), cards.map(|id| title(id).unwrap().0));
    let query = |id: &str| title(id).unwrap().1.to_lowercase();
    let picker = &groups[3].rows;
    let run = picker.iter().find(|row| row.keys == Keys::Range("⌘1".into(), "⌘9".into())).expect("numbered picker");
    assert!(picker.iter().any(|row| row.keys == Keys::Pair("↑".into(), "↓".into())
        && row.matches(&query("model_picker::Previous")) && row.matches(&query("model_picker::Next"))), "{picker:?}");
    assert!(picker.iter().all(|row| row.place.is_none()), "{picker:?}");
    // What's pinned: one row for its nine keys, and those that move one only on a face.
    let places = &groups[1].rows;
    assert!(places.iter().any(|row| row.matches(&query("area::OpenPin")) && row.keys == Keys::Range("⌘1".into(), "⌘9".into())), "{places:?}");
    assert!(places.iter().any(|row| row.matches(&query("pins::MoveEarlier")) && row.keys == Keys::One("⌥←".into()) && row.place.is_some()), "{places:?}");
    let writing = &groups[2].rows;
    assert!(writing.iter().any(|row| row.matches(&query("composer::ListPick"))
        && row.keys == Keys::Or(vec!["⇥".into(), "↩".into()]) && row.place.is_some()), "{writing:?}");
    // Rows that work wherever their group does come before those that need more.
    for group in &groups {
        let first_placed = group.rows.iter().position(|row| row.place.is_some()).unwrap_or(group.rows.len());
        assert!(group.rows[first_placed..].iter().all(|row| row.place.is_some()), "{group:?}");
    }
    assert!(groups.iter().map(|group| group.rows.len()).sum::<usize>() < shortcuts.len());
    // Search keeps only what it finds, within its groups, by what it does, where or its keys.
    let subs = kuvo::settings::keyboard::groups(&shortcuts, "sub-sessions");
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].title, "Sidebar & sessions");
    for (action, key) in [("sidebar::WalkUnfold", "→"), ("sidebar::WalkFold", "←")] {
        assert!(subs[0].rows.iter().any(|row| row.matches(&query(action)) && row.keys == Keys::One(key.into())), "{action}: {subs:?}");
    }
    let found = kuvo::settings::keyboard::groups(&shortcuts, &query("model_picker::Row3"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, groups[3].title);
    assert_eq!(found[0].rows.as_slice(), std::slice::from_ref(run));
    let sidebar = groups[0].rows.iter().find(|row| row.matches(&query("kuvo::ToggleSidebar"))).unwrap();
    assert!(shortcuts.iter().any(|row| row.title == sidebar.title && row.keys == "⌘B"));
    assert!(kuvo::settings::keyboard::groups(&shortcuts, "⌘b").iter().any(|group| group.rows.contains(sidebar)));
    assert!(kuvo::settings::keyboard::groups(&shortcuts, "zzz").is_empty());
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(700.)));
    // Help › Keyboard Shortcuts: over the window, a card for each group, its search ready to type in.
    click(cx, "rail-help");
    click(cx, "menu-item-Keyboard Shortcuts");
    assert!(shown(cx, "shortcuts-sheet") && shown(cx, "row-shortcut-0"));
    let tall = bounds(cx, "shortcuts-sheet").unwrap();
    cx.simulate_input("zz-no-such-shortcut");
    cx.run_until_parked();
    assert!(!shown(cx, "row-shortcut-0") && shown(cx, "shortcuts-empty"));
    assert_eq!(bounds(cx, "shortcuts-sheet"), Some(tall), "typing moves nothing");
    // Esc empties the search, then puts the sheet away.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "row-shortcut-0"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "shortcuts-sheet"));
    // Settings' own search finds one of them, and opens the list at it.
    let search = query("session_menu::RenameSession");
    let rename = groups[4].rows.iter().find(|row| row.matches(&search)).unwrap().title.clone();
    click(cx, "rail-settings");
    click(cx, "settings-search");
    cx.simulate_input(&search);
    cx.run_until_parked();
    click(cx, "found-shortcuts");
    let sheet = workspace.read_with(cx, |workspace, _| workspace.shortcuts().cloned()).expect("the list");
    assert_eq!(sheet.read_with(cx, |sheet, cx| sheet.search_field().read(cx).text().to_owned()), search);
    assert!(kuvo::settings::keyboard::groups(&shortcuts, &search).iter().any(|group| group.rows.iter().any(|row| row.title == rename)));
    // Its close button, and a click beside it, put it away too.
    click(cx, "shortcuts-close");
    assert!(!shown(cx, "shortcuts-sheet"));
}

/// What this computer's box is told of the Work Queue (`PATCH kuvo/work-queue/preferences`), in
/// order: whether it shows, as each is sent.
fn queue_told(stand_in: &StandIn) -> Vec<serde_json::Value> {
    stand_in.seen_at("PATCH", "kuvo/work-queue/preferences").into_iter().filter_map(|seen| seen.body).collect()
}

/// The Work Queue hidden or shown in this app is told to this computer's box (so its agents, with
/// no app connected, use it only when asked while it's hidden): as the app opens, and as it
/// changes from either place, once each; another area hidden tells it nothing.
#[gpui::test]
fn the_work_queue_shown_or_hidden_is_told_to_this_computer(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"appearance": {"hiddenAreas": ["queue"]}}"#).unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_with(cx, &path, stand_in.clone());
    assert_eq!(queue_told(&stand_in), vec![json!({ "visible": false })], "hidden as it opens");
    click(cx, "rail-settings");
    click(cx, "setting-general");
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Work Queue");
    assert_eq!(queue_told(&stand_in), vec![json!({ "visible": false }), json!({ "visible": true })]);
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Insights");
    assert_eq!(queue_told(&stand_in).len(), 2, "Insights is no agent's business");
    // A right-click on it in the rail: Hide Work Queue.
    let at = bounds(cx, "rail-queue").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    click(cx, "menu-item-Hide Work Queue");
    assert_eq!(queue_told(&stand_in).last(), Some(&json!({ "visible": false })));
    assert_eq!(queue_told(&stand_in).len(), 3);
}

/// A window on another computer's box tells it nothing: the choice is kept by this computer's own.
#[gpui::test]
fn another_computers_box_isnt_told_the_work_queue(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let (_workspace, cx) = open_with(cx, &path, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "setting-general");
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Work Queue");
    assert!(queue_told(&stand_in).is_empty());
}

/// An area you don't use leaves the rail, from a right-click on it or Settings › General, and
/// stays gone as the app opens again; its keys still open it, and it shows again from either place.
#[gpui::test]
fn an_area_hidden_leaves_the_rail_and_stays_gone_on_the_next_run(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    assert!(shown(cx, "rail-queue") && shown(cx, "rail-insights"));
    // A right-click on the Work Queue: Hide Work Queue.
    let at = bounds(cx, "rail-queue").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    click(cx, "menu-item-Hide Work Queue");
    assert!(!shown(cx, "rail-queue") && shown(cx, "rail-sessions"));
    assert_eq!(next_run(&path).appearance.hidden_areas, vec!["queue".to_owned()]);
    // Its keys still open it, and it shows while it's open.
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Queue, window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "rail-queue"));
    // Settings › General: Insights hidden there goes at once; the Work Queue shown again.
    click(cx, "rail-settings");
    click(cx, "setting-general");
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Insights");
    assert!(!shown(cx, "rail-insights") && !shown(cx, "rail-queue"));
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Work Queue");
    assert!(shown(cx, "rail-queue") && !shown(cx, "rail-insights"));
    let says = |cx: &mut VisualTestContext| settings(&workspace, cx).read_with(cx, |view, _| view.row_shown("row-sidebar-shows"));
    assert_eq!(says(cx).as_deref(), Some("All but Insights"));
    assert_eq!(next_run(&path).appearance.hidden_areas, vec!["insights".to_owned()]);
    // The last one hidden shown again: none hidden on the next run either.
    click(cx, "row-sidebar-shows-menu");
    click(cx, "menu-item-Insights");
    assert!(shown(cx, "rail-insights"));
    assert_eq!(says(cx).as_deref(), Some("Everything"));
    assert!(next_run(&path).appearance.hidden_areas.is_empty());
}

#[gpui::test]
fn a_file_kinds_source_choice_is_kept_across_app_runs(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let (workspace, cx) = open(cx, &path);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_read_at_once("ses_signup", window, cx);
        workspace.preview_file(&format!("{}/README.md", kuvo::stand_in::git::website()), window, cx);
    });
    cx.run_until_parked();
    click(cx, "file-source");
    assert_eq!(next_run(&path).panel.source_kinds, [yours::FileSourceKind::Markdown]);
    click(cx, "file-rendered");
    assert!(next_run(&path).panel.source_kinds.is_empty(), "switching back clears the saved choice");
}

#[gpui::test]
fn usage_notice_in_the_bell_selects_the_warned_plan(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_usage_sample(kuvo::stand_in::areas::UsageSample::CardsPlans);
    stand_in.tell_notices(told_notices());
    stand_in.list_bell(listed_bell());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let frame = serde_json::from_value(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame, BoxClient::new(stand_in), cx));
    cx.run_until_parked();
    click(cx, "notifications");
    click(cx, "notice-open-ntc_limit");
    assert!(shown(cx, "ledger-claude-mini-local-selected"));
    assert!(shown(cx, "card-claude-mini-local-line-five_hour"));
    assert!(!shown(cx, "notifications-card"));
    click(cx, "notifications");
    assert!(!shown(cx, "ring-card"));
}

#[gpui::test]
fn usage_notice_from_another_computer_opens_from_the_system_tag(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_usage_sample(kuvo::stand_in::areas::UsageSample::CardsPlans);
    let (notifier, cx) = home_over(cx, stand_in);
    for (id, computer, plan) in [("ntc_1", "serhat-mbp-key", "serhat-mbp"), ("ntc_2", "", "mini-local")] {
        cx.deactivate_window();
        let target = format!("usage:claude#{plan}|{computer}|account-agents-claude-code");
        let news = serde_json::from_value(json!({ "telling": true, "notices": [
            { "id": id, "at": 1, "notice": { "title": "Almost Out", "category": "usage", "data": { "open": target } } }
        ] })).unwrap();
        notifier.update(cx, |notifier, cx| {
            notifier.take_notices(computer, told(true, &[]), cx);
            notifier.take_notices(computer, news, cx);
        });
        let tag = cx.shown_system_notifications().last().unwrap().tag.to_string();
        assert_eq!(tag, format!("{id}|{computer}||{target}"));
        notifier.update(cx, |notifier, cx| notifier.clicked(&tag, cx));
        cx.run_until_parked();
        assert!(shown(cx, &format!("ledger-claude-{plan}-selected")));
        assert!(shown(cx, &format!("card-claude-{plan}-line-five_hour")));
    }
}

#[gpui::test]
fn usage_notice_without_a_destination_has_no_open_button(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(told_notices());
    let mut rows = listed_bell();
    rows[0].as_object_mut().unwrap().remove("open");
    stand_in.list_bell(rows);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let frame = serde_json::from_value(stand_in.bell_frame()).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_setup(frame, BoxClient::new(stand_in), cx));
    cx.run_until_parked();
    click(cx, "notifications");
    assert!(shown(cx, "notice-ntc_limit"));
    assert!(!shown(cx, "notice-open-ntc_limit"));
}

#[gpui::test]
fn usage_notice_for_a_plan_off_the_rail_opens_accounts(cx: &mut TestAppContext) {
    // Settings answers on its own thread.
    cx.executor().allow_parking();
    let (notifier, cx) = home_over(cx, StandIn::at(Replies::Never, NOW));
    notifier.update(cx, |notifier, cx| notifier.clicked("ntc_1|||usage:claude#gone||account-agents-claude-code", cx));
    cx.run_until_parked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !shown(cx, "row-account-claude-sam@example.com-plan") {
        assert!(std::time::Instant::now() < deadline, "Accounts never showed Claude");
        std::thread::sleep(std::time::Duration::from_millis(1));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_refused_queue_edit_opens_the_item(cx: &mut TestAppContext) {
    let (notifier, cx) = home_over(cx, StandIn::at(Replies::Never, NOW));
    notifier.update(cx, |notifier, cx| notifier.clicked("ntc_1|key_devbox||item:wqi_231", cx));
    cx.run_until_parked();
    assert!(shown(cx, "item-head") && shown(cx, "item-session-ses_signup"));
}

/// Whether a plan nearly used up notifies you is one switch for all your computers: as they had it
/// before anybody chose, and off keeps it in the bell.
#[gpui::test]
fn the_plan_switch_is_for_all_computers(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_with(cx, &path, stand.clone());
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    // (On there before anybody chose.)
    click(cx, "row-notify-plan-almost-out-switch");
    let sent = |stand: &StandIn| stand.seen_at("POST", "kuvo/data/edits").pop().unwrap().body.unwrap();
    assert_eq!((&sent(&stand)["fields"], &sent(&stand)["baseRevision"]), (&json!({ "underTenPercent": "inKuvo" }), &json!("first")));
    click(cx, "row-notify-plan-almost-out-switch");
    assert_eq!((&sent(&stand)["fields"], &sent(&stand)["baseRevision"]), (&json!({ "underTenPercent": "background" }), &json!("next")));
}

#[gpui::test]
fn a_plan_switch_waits_for_the_main_computer(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand = StandIn::at(Replies::Never, NOW);
    stand.plan_notices(
        Ok(json!({"revision":"one","fields":{"underTenPercent":"background"},"choices":[],"deleted":false,"owner":"main","stale":true})),
        true,
    );
    let (workspace, cx) = open_with(cx, &path, stand.clone());
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    let view = settings(&workspace, cx);
    click(cx, "row-notify-plan-almost-out-switch");
    // As you set it, waiting for the main computer: not a switch to press again meanwhile.
    let stands = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.row_switch("row-notify-plan-almost-out"));
    assert_eq!(stands(cx), Some((false, false)));
    assert!(shown(cx, "row-notify-plan-almost-out-busy-label"));
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    assert_eq!(stands(cx), Some((false, false)));
    stand.plan_notices(
        Ok(json!({"revision":"two","fields":{"underTenPercent":"never"},"choices":[],"deleted":false,"owner":"main","stale":false})),
        false,
    );
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    assert_eq!(stands(cx), Some((false, true)));
    assert!(!shown(cx, "row-notify-plan-almost-out-busy-label"));
}

#[gpui::test]
fn plan_notices_conflict_uses_the_offered_choice(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand = StandIn::at(Replies::Never, NOW);
    stand.plan_notices(Ok(json!({"revision":"one","fields":{"underTenPercent":"never"},"choices":[{"id":"choice1","field":"underTenPercent","base":"background","accepted":"never","proposed":"background"}],"deleted":false,"owner":"main","stale":false})),false);
    let (workspace, cx) = open_with(cx, &path, stand.clone());
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    assert!(shown(cx, "row-notify-plan-almost-out-keep-off"));
    click(cx, "row-notify-plan-almost-out-turn-on");
    let sent = stand.seen_at("POST", "kuvo/data/edits").pop().unwrap().body.unwrap();
    assert_eq!(sent["resolve"], json!({"id":"choice1","use":"proposed"}));
    assert!(sent.get("fields").is_none());
    assert_eq!(settings(&workspace, cx).read_with(cx, |v, _| v.row_switch("row-notify-plan-almost-out")), Some((true, true)));
}

#[gpui::test]
fn plan_notices_on_an_older_computer_are_read_only(cx: &mut TestAppContext) {
    let (_folder, path) = kept();
    let stand = StandIn::at(Replies::Never, NOW);
    stand.plan_notices(Ok(json!({"revision":"one","fields":{},"choices":[],"deleted":false,"owner":"key_old","stale":false})), false);
    let (workspace, cx) = open_with(cx, &path, stand.clone());
    click(cx, "rail-settings");
    click(cx, "setting-notifications");
    assert_eq!(settings(&workspace, cx).read_with(cx, |v, _| v.row_switch("row-notify-plan-almost-out")).filter(|(_, can)| *can), None);
    assert!(settings(&workspace, cx).read_with(cx, |v, _| v.page_words()).contains("newer"));
    // An older local computer can also refuse the kind itself.
    click(cx, "setting-general");
    stand.plan_notices(Err(400), false);
    click(cx, "setting-notifications");
    assert_eq!(settings(&workspace, cx).read_with(cx, |v, _| v.row_switch("row-notify-plan-almost-out")).filter(|(_, can)| *can), None);
    assert!(settings(&workspace, cx).read_with(cx, |v, _| v.page_words()).contains("newer"));
}

#[gpui::test]
fn plan_notices_follow_the_senders_delivery_when_finishes_are_muted(cx: &mut TestAppContext) {
    use kuvo_box::notices::NoticeKind;
    let (notifier, desk) = notifier(cx);
    cx.update(|cx| yours::change(yours::Change::Notify(NoticeKind::Finished, false), cx));
    notifier.update(cx, |n, cx| n.take_notices("mac", told(true, &[]), cx));
    let notices = serde_json::from_value(json!({"telling":true,"notices":[
        {"id":"ntc_plan","at":1,"notice":{"title":"Almost Out","category":"usage","data":{"system":"0"}}},
        {"id":"ntc_second","at":2,"notice":{"title":"Almost Out","category":"usage","data":{}}}
    ]}))
    .unwrap();
    notifier.update(cx, |n, cx| n.take_notices("mac", notices, cx));
    assert_eq!(desk.borrow().posts.len(), 1);
    assert_eq!(desk.borrow().posts[0].title, "Almost Out");
    assert_eq!(notifier.read_with(cx, |n, _| n.in_kuvo().len()), 0);
}

/// Why an update failed is said whole, on as many lines as it takes: the row grows with it. An
/// update that went through says so once: a check beside its title.
#[gpui::test]
fn a_failed_updates_reason_is_said_whole(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (notifier, cx) = home_over(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    let long = "This Mac · The update could not be installed: another copy of it was still running, and it didn’t close when it was asked to. Quit it, then try again.";
    let mut done = update_row("ntc_done", "Codex updated to 0.174.0", ("codex", "codex-cli"), "updated");
    done["detail"] = json!(long);
    stand_in.list_bell(vec![listed_update(long, "Try Again", false), done]);
    hear(&stand_in, &notifier, cx);
    click(cx, "notifications");
    let line = kuvo_ui::TypeSize::Caption.line_height();
    let why = bounds(cx, "notice-ntc_none-detail").expect("why it failed");
    assert!(why.size.height >= line * 2., "on more than one line: {why:?}");
    let row = bounds(cx, "notice-ntc_none").expect("its row");
    let again = bounds(cx, "notice-update-ntc_none").expect("Try Again");
    assert!(why.bottom() <= row.bottom() && why.right() <= again.left(), "inside its row, beside Try Again: {why:?} {row:?} {again:?}");
    assert!(bounds(cx, "notice-ntc_done-detail").expect("its line").size.height <= line + px(1.), "news stays on its one line");
    let check = bounds(cx, "notice-updated-ntc_done").expect("its check");
    assert!(check.size.width <= px(20.), "only a check: {check:?}");
}
