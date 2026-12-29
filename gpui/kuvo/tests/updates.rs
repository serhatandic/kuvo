//! Settings › Updates as someone uses it: which computers have the newest Kuvo, what's in the way on
//! one that doesn't, the two choices for all of them, and the app's own row. The app's updater (Sparkle in a
//! bundle) is outside the app, so it's stood in for (`updates::stand_in`); it says when it changed
//! by itself through the same channel Sparkle's delegate does. Clicks go through the window.

use std::rc::Rc;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::SettingsView;
use kuvo::stand_in::settings::updates::{HERE, Its, agent};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::updates::Updates;
use kuvo::updates::stand_in::StandIn as Updater;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::update_menu::AppStep;
use kuvo_protocol::settings_pages::updates::{AgentUpdates, Trouble};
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
    click(cx, "column-settings");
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

/// This Mac on the newest Kuvo, devbox that couldn't get it, and studio-mini, which is away.
fn three() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| {
        let mut devbox = Its::new("key_devbox", "devbox", "0.8.0-beta.102");
        devbox.kuvo.trouble = Some(Trouble::Failed("The disk was full"));
        let mut studio = Its::new("key_studio", "studio-mini", "0.8.0-beta.102");
        studio.away = true;
        settings.updates.computers = vec![Its::new(HERE, "This Mac", "0.8.0-beta.103"), devbox, studio];
    });
    stand_in
}

fn asked(stand_in: &StandIn) -> Vec<String> {
    let mut asked = Vec::new();
    stand_in.settings(|settings| asked = settings.updates.asked.clone());
    asked
}

/// One line for the computers that are well, one for each that isn't, and what helps is on it.
#[gpui::test]
fn only_computers_that_differ_have_a_row_and_can_be_told_to_try_again(cx: &mut TestAppContext) {
    let stand_in = three();
    let mut opened = open_on(cx, None, stand_in.clone());
    assert!(!shown(opened.cx, "computer-page"), "for all of them, not on one computer's page");
    assert_eq!(detail(&mut opened, "row-kuvo").as_deref(), Some("0.8.0-beta.103"));
    assert_eq!(detail(&mut opened, "row-computer-key_devbox").as_deref(), Some("The disk was full. It tries again by itself in a minute."));
    assert_eq!(detail(&mut opened, "row-away").as_deref(), Some("It has 0.8.0-beta.102."));
    assert!(shown(opened.cx, "row-kuvo-done") && shown(opened.cx, "row-computer-key_devbox-failed"));
    click(opened.cx, "row-computer-key_devbox-try-again");
    click(opened.cx, "row-kuvo-check-now");
    assert_eq!(asked(&stand_in), ["again key_devbox", "look"]);
}

/// Betas and how agents update are one choice each, for every computer. The app that updates
/// itself goes by the same choice.
#[gpui::test]
fn the_two_choices_are_for_every_computer_and_the_app_follows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.updates.computers = vec![Its::new(HERE, "This Mac", "0.8.0")]);
    let (updater, _tell, changes) = updater("0.8.0");
    let opened = open_on(cx, Some((updater.clone(), changes)), stand_in.clone());
    click(opened.cx, "row-kuvo-versions-menu");
    click(opened.cx, "menu-item-By itself, betas too");
    click(opened.cx, "row-agent-versions-menu");
    click(opened.cx, "menu-item-When I say so");
    stand_in.settings(|settings| {
        assert_eq!(settings.updates.chosen.betas, Some(true));
        assert_eq!(settings.updates.chosen.agents, AgentUpdates::Asks);
    });
    assert_eq!(*updater.asked.borrow(), ["betas on"]);
    // Check Now looks for the app too.
    click(opened.cx, "row-kuvo-check-now");
    assert_eq!(updater.asked.borrow().last().map(String::as_str), Some("check quietly"));
}

/// Chosen on another computer, while this app's Settings were closed.
#[gpui::test]
fn the_app_asks_whether_betas_are_wanted_as_it_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| {
        settings.updates.computers = vec![Its::new(HERE, "This Mac", "0.8.0-beta.103")];
        settings.updates.chosen.betas = Some(false);
    });
    let updater = Rc::new(Updater::new("0.8.0-beta.103", None));
    let held = cx.update(|cx| Updates::install(updater.clone(), None, cx));
    held.update(cx, |updates, cx| updates.opened(BoxClient::new(stand_in), cx));
    cx.run_until_parked();
    assert_eq!(*updater.asked.borrow(), ["betas off"]);
}

/// Where agents are updated by hand, one that's behind has a row, once for all computers.
#[gpui::test]
fn an_agent_updated_by_hand_is_updated_everywhere_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| {
        settings.updates.chosen.agents = AgentUpdates::Asks;
        settings.updates.computers = ["0.179.0", "0.178.0"].iter().zip([(HERE, "This Mac"), ("key_devbox", "devbox")]).map(|(version, (key, name))| {
            Its { agents: vec![agent("codex", "Codex", version, Some("0.180.0"))], ..Its::new(key, name, "0.8.0") }
        }).collect();
    });
    let mut opened = open_on(cx, None, stand_in.clone());
    assert_eq!(detail(&mut opened, "row-agent-codex").as_deref(), Some("You have 0.179.0 on this Mac and 0.178.0 on devbox."));
    click(opened.cx, "row-agent-codex-update");
    assert_eq!(asked(&stand_in), ["update codex"]);
}

/// The app has a row of its own only where it isn't as the computers' updates would have it.
#[gpui::test]
fn the_app_says_only_what_keeps_it_from_the_newest(cx: &mut TestAppContext) {
    let (tell, changes) = async_channel::unbounded();
    let updater = Rc::new(Updater::installed("0.8.0-beta.62", Some(NOW - HOUR)));
    let mut opened = open(cx, Some((updater.clone(), changes)));
    assert!(shown(opened.cx, "row-kuvo") && !shown(opened.cx, "row-app-version"));
    // A newer one is being made ready: nothing to press.
    updater.facts.borrow_mut().step = AppStep::Preparing;
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-app-version").as_deref(), Some("You don’t need to do anything now. Once it’s ready, a restart finishes it."));
    assert!(!shown(opened.cx, "row-app-version-restart-to-update"));
    updater.facts.borrow_mut().step = AppStep::Nothing;
    // It was switched: the new one opens once the app restarts, which it can at once from here.
    updater.facts.borrow_mut().ready = Some("0.8.0-beta.63".into());
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-app-version").as_deref(), Some("Restart to finish the update. Or leave it, and it finishes the next time you open Kuvo."));
    assert!(shown(opened.cx, "row-app-version-restart-to-update"));
    // It restarted, and something kept the new one out: that, and Restart again.
    updater.facts.borrow_mut().held = Some("Another copy of Kuvo was still open.".into());
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-app-version").as_deref(), Some("Another copy of Kuvo was still open."));
    assert!(shown(opened.cx, "row-app-version-restart-to-update"));
    // It didn't open, and the one before went on: why, in a sentence.
    updater.facts.borrow_mut().ready = None;
    updater.facts.borrow_mut().notice = Some("Kuvo 0.8.0-beta.63 didn’t open, so you’re back on beta.62.".into());
    tell.try_send(()).unwrap();
    opened.cx.run_until_parked();
    assert_eq!(detail(&mut opened, "row-app-version").as_deref(), Some("Kuvo 0.8.0-beta.63 didn’t open, so you’re back on beta.62."));
    assert!(!shown(opened.cx, "row-app-version-restart-to-update"));
}

#[gpui::test]
fn an_app_that_cant_update_itself_says_so(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    // (Sparkle said why once, in its own window; it can't check from then on.)
    updater.facts.borrow_mut().can_check = false;
    let mut opened = open(cx, Some((updater, changes)));
    assert_eq!(detail(&mut opened, "row-app-version").as_deref(), Some("Get the newest Kuvo from kuvo.run/download and install it. Your sessions and settings stay."));
}

#[gpui::test]
fn the_search_finds_updates_from_the_computers_side(cx: &mut TestAppContext) {
    let (updater, _tell, changes) = updater("0.8.0");
    let mut opened = open(cx, Some((updater, changes)));
    // On a computer's page, "beta" finds Updates among the topics, and goes there.
    click(opened.cx, "settings-computer-here");
    click(opened.cx, "settings-search");
    opened.cx.simulate_input("beta");
    opened.cx.run_until_parked();
    assert!(shown(opened.cx, "found-topic-updates"));
    click(opened.cx, "found-topic-updates");
    let view = settings(&mut opened);
    assert_eq!(view.read_with(opened.cx, |view, _| view.place()), "yours/updates");
    assert!(shown(opened.cx, "row-kuvo-versions"));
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
