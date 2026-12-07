//! Settings › Updates as someone uses it: the app's version, Check Now, checking and downloading
//! by itself, betas, and where Kuvo on this Mac's own version is. The app's updater (Sparkle in a
//! bundle) is outside the app, so it's stood in for (`updates::stand_in`); it says when it changed
//! by itself through the same channel Sparkle's delegate does. Clicks go through the window.

use std::rc::Rc;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::SettingsView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::updates::Updates;
use kuvo::updates::stand_in::StandIn as Updater;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const HOUR: f64 = 3_600_000.0;

struct Opened<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

/// The window, with the app's updater set as `updater` says (none: a build that doesn't update
/// itself), at Settings › Updates.
fn open(cx: &mut TestAppContext, updater: Option<(Rc<Updater>, async_channel::Receiver<()>)>) -> Opened<'_> {
    open_on(cx, updater, StandIn::at(Replies::Never, NOW))
}

/// The same, with the window's box `stand_in`.
fn open_on(cx: &mut TestAppContext, updater: Option<(Rc<Updater>, async_channel::Receiver<()>)>, stand_in: StandIn) -> Opened<'_> {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        if let Some((updater, changes)) = updater {
            Updates::install(updater, Some(changes), cx);
        }
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    click(cx, "rail-settings");
    click(cx, "setting-updates");
    Opened { workspace, cx }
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

fn settings(opened: &mut Opened) -> Entity<SettingsView> {
    opened.workspace.read_with(opened.cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned()).expect("Settings"))
}

fn detail(opened: &mut Opened, key: &str) -> Option<String> {
    let view = settings(opened);
    view.read_with(opened.cx, |view, _| view.row_detail(key))
}

fn updater(version: &str) -> (Rc<Updater>, async_channel::Sender<()>, async_channel::Receiver<()>) {
    let (tell, changes) = async_channel::unbounded();
    (Rc::new(Updater::new(version, Some(NOW - HOUR))), tell, changes)
}

#[gpui::test]
fn updates_says_the_version_and_checks_now(cx: &mut TestAppContext) {
    let (updater, tell, changes) = updater("0.8.0");
    let mut opened = open(cx, Some((updater.clone(), changes)));
    // Under your own settings: the app's, on this device.
    assert!(shown(opened.cx, "settings-yours-title"));
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Last checked 1 hour ago."));
    assert!(!shown(opened.cx, "row-version-badge"), "a release has no Beta mark");
    // Check Now: the updater looks (its own window shows what it finds).
    click(opened.cx, "row-version-check-now");
    assert_eq!(*updater.asked.borrow(), ["check"]);
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("An update is under way."));
    // Pressed again meanwhile, it's asked again: Sparkle brings its window forward (one lost
    // behind others is found again from here or the menu).
    click(opened.cx, "row-version-check-now");
    assert_eq!(updater.asked.borrow().len(), 2);
    // It ends by itself, and says so as Sparkle does: the page follows.
    updater.checked(NOW);
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Last checked just now."));
}

#[gpui::test]
fn an_updater_that_couldnt_start_says_so_and_checks_nothing(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    // (Sparkle said why once, in its own window; it can't check from then on.)
    updater.facts.borrow_mut().can_check = false;
    let mut opened = open(cx, Some((updater.clone(), changes)));
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Kuvo can’t check for updates now."));
    click(opened.cx, "row-version-check-now");
    assert!(updater.asked.borrow().is_empty());
}

#[gpui::test]
fn checking_downloading_and_betas_are_switched_here(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    let mut opened = open(cx, Some((updater.clone(), changes)));
    // Downloading by itself, then off again.
    click(opened.cx, "row-update-downloads-switch");
    click(opened.cx, "row-update-downloads-switch");
    // Betas on: a release gets none until you say.
    click(opened.cx, "row-update-betas-switch");
    // Checking off: downloading by itself goes with it, and says why it can't be switched.
    click(opened.cx, "row-update-checks-switch");
    assert_eq!(*updater.asked.borrow(), ["downloads on", "downloads off", "betas on", "checks off"]);
    let view = settings(&mut opened);
    assert_eq!(view.read_with(opened.cx, |view, _| view.row_why("row-update-downloads")).as_deref(), Some("Turn on automatic checks first."));
    click(opened.cx, "row-update-downloads-switch");
    assert_eq!(updater.asked.borrow().len(), 4, "a switch that can't be switched sends nothing");
    click(opened.cx, "row-update-checks-switch");
    assert_eq!(updater.asked.borrow().last().map(String::as_str), Some("checks on"));
}

#[gpui::test]
fn a_beta_is_marked_and_gets_betas(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0-beta.2");
    let opened = open(cx, Some((updater.clone(), changes)));
    assert!(shown(opened.cx, "row-version-badge"));
    // On already, unless you chose otherwise: turning it off is what's sent.
    click(opened.cx, "row-update-betas-switch");
    assert_eq!(*updater.asked.borrow(), ["betas off"]);
}

#[gpui::test]
fn a_build_that_doesnt_update_itself_says_so_and_offers_nothing(cx: &mut TestAppContext) {
    let mut opened = open(cx, None);
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("This build doesn’t update itself."));
    for control in ["row-version-check-now", "row-update-checks-switch", "row-update-downloads-switch", "row-update-betas-switch"] {
        assert!(!shown(opened.cx, control), "{control}");
    }
}

/// On Windows and Linux the app's updates come with its computer's Kuvo: what's there to see is the
/// version, when it looked, Check Now, and what came of it. Nothing is chosen.
#[gpui::test]
fn an_installed_apps_updates_come_by_themselves(cx: &mut TestAppContext) {
    let (tell, changes) = async_channel::unbounded();
    let updater = Rc::new(Updater::installed("0.8.0-beta.62", Some(NOW - HOUR)));
    let mut opened = open(cx, Some((updater.clone(), changes)));
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Last checked 1 hour ago."));
    assert!(shown(opened.cx, "row-version-badge"));
    for control in ["row-update-checks", "row-update-downloads", "row-update-betas", "row-version-restart"] {
        assert!(!shown(opened.cx, control), "{control}");
    }
    // (The page asks how it stands as it's opened; only Check Now looks for an update.)
    click(opened.cx, "row-version-check-now");
    assert_eq!(*updater.asked.borrow(), ["check quietly", "check"]);
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("An update is under way."));
    // It was switched: the new one opens once the app restarts, which it can at once from here.
    updater.checked(NOW);
    updater.facts.borrow_mut().ready = Some("0.8.0-beta.63".into());
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Kuvo 0.8.0-beta.63 is ready. It opens once Kuvo restarts."));
    assert!(shown(opened.cx, "row-version-restart") && !shown(opened.cx, "row-version-check-now"));
    // It didn't open, and the one before went on: why, in a sentence.
    updater.facts.borrow_mut().ready = None;
    updater.facts.borrow_mut().notice = Some("Kuvo 0.8.0-beta.63 didn’t open on this PC, so Kuvo went on with 0.8.0-beta.62.".into());
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-version").as_deref(), Some("Last checked just now."));
    assert!(shown(opened.cx, "row-version-notice"));
    assert!(shown(opened.cx, "row-version-check-now"));
}

/// One version and one Check Now: Kuvo on your computers updates with the app, so there's no second
/// row for it (#5210).
#[gpui::test]
fn updates_has_one_version_and_one_check_now(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    let stand_in = StandIn::at(Replies::Never, NOW);
    let opened = open_on(cx, Some((updater, changes)), stand_in.clone());
    assert!(shown(opened.cx, "row-version") && shown(opened.cx, "row-version-check-now"));
    assert!(!shown(opened.cx, "row-update-computer") && !shown(opened.cx, "row-update-computer-check-for-updates"));
    assert!(stand_in.seen_at("POST", "kuvo/update").is_empty());
}

#[gpui::test]
fn the_search_finds_updates_from_the_computers_side(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    let mut opened = open(cx, Some((updater, changes)));
    // On a computer's page, "beta" finds Updates' row among the topics, and goes there.
    click(opened.cx, "settings-computer-here");
    click(opened.cx, "settings-search");
    opened.cx.simulate_input("beta");
    opened.cx.run_until_parked();
    assert!(shown(opened.cx, "found-topic-updates"));
    click(opened.cx, "found-topic-updates");
    let view = settings(&mut opened);
    assert_eq!(view.read_with(opened.cx, |view, _| view.place()), "yours/updates");
    assert!(shown(opened.cx, "row-update-betas"));
}

/// `kuvo --updater-status` outside an app bundle (as `cargo run` has it): no feed, no Sparkle, and
/// it says so and fails, starting nothing. (In a bundle the release and scripts/try-desktop-update.sh
/// check it loads.)
#[cfg(target_os = "macos")]
#[test]
fn the_updater_status_of_a_build_outside_a_bundle_says_it_has_no_sparkle() {
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_kuvo")).arg("--updater-status").env_clear().env("HOME", std::env::temp_dir()).output().expect("kuvo runs");
    assert_eq!(ran.status.code(), Some(1));
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(said.contains("feed: none"), "{said}");
    assert!(String::from_utf8_lossy(&ran.stderr).starts_with("sparkle: "), "{}", String::from_utf8_lossy(&ran.stderr));
}
