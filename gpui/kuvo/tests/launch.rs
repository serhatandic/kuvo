//! The app opening on a computer, as someone meets it: a new Mac set up, one whose Kuvo is here
//! already, an earlier Kuvo Code's sessions the box won't move yet, a box that doesn't start, and a
//! build that never installs. The installer is a stand-in (a shell script in a bundle of the
//! test's own, saying what each test tells it to) and so is the box: nothing real is installed,
//! started or reached. Clicks and keys go through the window; waiting is on the test's own clock.

#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::launch::{Attached, Launch, Opens, Said, Stage};
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::this_kuvo::{ASKS_EVERY, SILENT_AFTER, STOPPED_AFTER, Stands};
use kuvo_box::install::stand_in::Bundle;
use kuvo_box::install::{Installer, OnlyAttaches, Progress, Step, Verb};
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const TRIAL: &str = "run.kuvo.code.trial713.p5";
const ROOT: &str = ".kuvo-trial713-p5";

/// Whether this computer's box answers yet, as the test says: none, or the stand-in.
#[derive(Clone, Default)]
struct Here {
    stand_in: Arc<Mutex<Option<StandIn>>>,
    asked: Arc<Mutex<usize>>,
}

impl Here {
    fn answers(&self, stand_in: &StandIn) {
        *self.stand_in.lock().unwrap() = Some(stand_in.clone());
    }

    fn stops(&self) {
        *self.stand_in.lock().unwrap() = None;
    }

    fn asked(&self) -> usize {
        *self.asked.lock().unwrap()
    }

    fn attach(&self) -> Arc<dyn Fn() -> Attached + Send + Sync> {
        let here = self.clone();
        Arc::new(move || {
            *here.asked.lock().unwrap() += 1;
            match here.stand_in.lock().unwrap().clone() {
                Some(stand_in) => {
                    let boxes = kuvo::home::stand_in_boxes(stand_in);
                    let first = boxes.nearest().expect("the stand-in is the nearest box");
                    Ok((boxes, first))
                }
                None => Err(NOT_RUNNING.into()),
            }
        })
    }
}

fn open<'a>(cx: &'a mut TestAppContext, installer: Result<Installer, OnlyAttaches>, here: &Here) -> (Entity<Launch>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let opens = Opens { installer, attach: here.attach(), waits_within: WAITS };
    let window = cx.add_window(move |window, cx| Launch::new(opens, false, window, cx));
    let launch = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.run_until_parked();
    (launch, cx)
}

fn carried(folder: &Path) -> (Bundle, Result<Installer, OnlyAttaches>) {
    let bundle = Bundle::make(folder, TRIAL);
    let installer = Installer::for_app(&bundle.executable(), Some(ROOT), folder);
    assert!(installer.is_ok());
    (bundle, installer)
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

fn wait(cx: &mut VisualTestContext, how_long: Duration) {
    cx.executor().advance_clock(how_long);
    cx.run_until_parked();
}

fn line(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> String {
    launch.read_with(cx, |launch, _| launch.line().0.to_string())
}

fn message(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> Option<String> {
    launch.read_with(cx, |launch, _| launch.message().map(|message| message.to_string()))
}

/// The app as it opened, read at once (nothing here follows a box on a thread).
fn opened(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> bool {
    let Some(home) = launch.read_with(cx, |launch, _| launch.home().cloned()) else { return false };
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    true
}

/// The release the app carries, handed once to this computer's Kuvo as it answers
/// (`kuvo/box/update {from}`): it brings your computers up to it together.
fn handed_release(box_here: &StandIn, installer: &Result<Installer, OnlyAttaches>) -> bool {
    let release = installer.as_ref().expect("a carried installer").carried().release.clone();
    let seen = box_here.seen_at("POST", "kuvo/box/update");
    seen.len() == 1 && seen[0].body.as_ref().and_then(|body| body["from"].as_str()) == release.to_str()
}

fn verbs(bundle: &Bundle) -> Vec<String> {
    bundle.asked().iter().map(|line| line.split(' ').next().unwrap_or_default().to_owned()).collect()
}

/// What reaching this computer's Kuvo says when it isn't answering (`kuvo_box::place`'s words).
const NOT_RUNNING: &str = "Kuvo on this Mac isn't running.";
/// How long these tests' window waits on something else at work before it says so.
const WAITS: Duration = Duration::from_secs(20);
const FRESH: &str = r#"{"verdict":"fresh","verb":"new","status":{}}"#;
const DONE: &str = r#"{"result":"done","verdict":"ours","started":true,"status":{}}"#;
/// A move's steps as the box lists them ahead of where it is (`kuvo/box/rehome`'s `steps`).
const STEPS: &str = r#""steps":[{"step":"plan","title":"Checking this Mac"},{"step":"clone","title":"Copying your sessions and settings"},{"step":"database","title":"Bringing your sessions up to date"},{"step":"check","title":"Checking nothing is missing"},{"step":"clear","title":"Finishing up"}]"#;

/// What `status` says of an earlier Kuvo Code's sessions to move.
fn to_move() -> String {
    format!(r#"{{"verdict":"app-07","verb":"move","status":{{{STEPS}}}}}"#)
}

/// How each step in the move's list stands, in order, as it's drawn.
fn steps_drawn(cx: &mut VisualTestContext) -> Vec<&'static str> {
    (1..=5).map(|place| ["done", "now", "stopped", "ahead"].into_iter().find(|state| shown(cx, &format!("launch-step-{place}-{state}"))).unwrap_or("missing")).collect()
}

#[gpui::test]
fn a_new_mac_is_set_up_and_lands_in_the_welcome(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[r#"{"step":"checking"}"#, r#"{"step":"engine"}"#, DONE]);
    let box_here = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let here = Here::default();
    here.answers(&box_here);
    let carried_release = installer.clone();
    let (launch, cx) = open(cx, installer, &here);
    // The installer was asked what's here, then to make what it named, and nothing else.
    assert_eq!(verbs(&bundle), ["status", "new"]);
    // Its box answers: the app is open on the first run's welcome, in the same card.
    assert!(opened(&launch, cx));
    // (This Mac's Kuvo is ready: the card opens on the agents, with no row for it.)
    assert!(shown(cx, "first-run-card") && !shown(cx, "first-run-computer-starting") && !shown(cx, "launch-computer"));
    assert!(handed_release(&box_here, &carried_release));
}

#[gpui::test]
fn a_wiped_mac_waits_for_reinstall_without_attaching(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"fresh","verb":null,"offer":"reinstall-local","status":{}}"#]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::ReinstallOffered));
    assert_eq!(verbs(&bundle), ["status"]);
    assert_eq!(line(&launch, cx), "Starting…");
    assert!(launch.read_with(cx, |launch, _| launch.line().1));
    assert!(!opened(&launch, cx));
    assert_eq!(here.asked(), 0);
}

/// A wiped Mac offers to set Kuvo up anew; nothing runs until you choose it, then the installer's
/// `new` sets it up and it starts.
#[gpui::test]
fn a_wiped_mac_reinstalls_on_your_word(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"fresh","verb":null,"offer":"reinstall-local","status":{}}"#]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(shown(cx, "launch-reinstall") && shown(cx, "launch-reinstall-go"));
    assert_eq!(verbs(&bundle), ["status"]);
    let at = bounds(cx, "launch-reinstall-go").expect("Reinstall").center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Starting));
    assert!(!shown(cx, "launch-reinstall"));
}

#[gpui::test]
fn setting_up_is_said_on_this_mac_s_row_in_the_welcome_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    // Made and started, its server not up yet: the card waits, on the same row.
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Starting));
    assert!(shown(cx, "first-run-card") && shown(cx, "launch-computer") && !shown(cx, "launch-again"));
    assert_eq!(line(&launch, cx), "Starting…");
    // While the installer works, the row says so; with the box's words for a step once it sends any.
    launch.update(cx, |launch, cx| {
        launch.progress(Progress::Running { verb: Verb::New, verdict: Some("fresh".into()), moved: Default::default() }, cx);
        launch.progress(Progress::Step(Step { step: "checking".into(), ..Step::default() }), cx);
    });
    assert_eq!(line(&launch, cx), "Setting up…");
    launch.update(cx, |launch, cx| launch.progress(Progress::Step(Step { step: "engine".into(), title: Some("Downloading the engine".into()), ..Step::default() }), cx));
    assert_eq!(line(&launch, cx), "Setting up · Downloading the engine");
    cx.run_until_parked();
    assert!(shown(cx, "launch-computer") && shown(cx, "launch-next"));
}

/// Kuvo was quit from its tray: opening the app starts it, and nothing reads as being set up anew.
#[gpui::test]
fn opening_the_app_starts_a_kuvo_that_was_quit(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"machine","verb":"new","status":{}}"#]).says("new", None, 0, &[r#"{"result":"done","verdict":"machine","started":true}"#]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert_eq!(line(&launch, cx), "Starting…");
    assert!(!shown(cx, "first-run-card") && !shown(cx, "launch-computer") && !shown(cx, "launch-again"));
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn a_box_that_takes_a_moment_to_start_is_waited_for(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(!opened(&launch, cx));
    wait(cx, Duration::from_secs(3));
    assert!(!opened(&launch, cx) && shown(cx, "launch-computer"));
    // Its server is up: the next ask finds it.
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
    assert!(shown(cx, "first-run-card") && !shown(cx, "first-run-computer-failed") && !shown(cx, "first-run-computer-starting"));
    assert_eq!(verbs(&bundle), ["status", "new"]);
}

#[gpui::test]
fn a_box_that_never_starts_is_said_and_tried_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    // Not answering in time: its installer starts it once more (`new`), and it's waited for again.
    wait(cx, Duration::from_secs(61));
    assert_eq!(verbs(&bundle), ["status", "new", "new"]);
    assert!(!shown(cx, "launch-again"));
    wait(cx, Duration::from_secs(61));
    assert_eq!(line(&launch, cx), "Kuvo didn’t start");
    assert!(shown(cx, "launch-message") && shown(cx, "launch-again") && shown(cx, "first-run-card"));
    // Try Again asks the installer from the start: by now it says the box is there, and only
    // attaches.
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    click(cx, "launch-again");
    assert_eq!(verbs(&bundle), ["status", "new", "new", "status", "status"]);
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn what_the_box_refuses_is_said_in_its_words_with_try_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let offline = "The engine couldn't be downloaded. Check that this Mac is online, then try again.";
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 1, &[r#"{"step":"engine"}"#, &format!(r#"{{"result":"failed","message":"{offline}"}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(line(&launch, cx), "Couldn’t set up Kuvo");
    assert_eq!(message(&launch, cx).as_deref(), Some(offline));
    assert!(shown(cx, "first-run-card") && shown(cx, "launch-message") && shown(cx, "launch-again"));
    // Return is Try Again. Online by then: it's made, and the app opens.
    bundle.says("new", None, 0, &[DONE]);
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle), ["status", "new", "status", "new"]);
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn a_move_the_box_refuses_is_said_in_its_words(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let not_yet = "This Mac has 2.1 GB free, and moving needs 6.4 GB. Free up some space, then try again.";
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 1, &[&format!(r#"{{"result":"refused","message":"{not_yet}","verdict":"app-07","verb":"move","status":{{{STEPS}}}}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert_eq!(line(&launch, cx), "Couldn’t move your sessions");
    assert_eq!(message(&launch, cx).as_deref(), Some(not_yet));
    // Try Again, and no second line under it.
    assert!(shown(cx, "launch-again") && !shown(cx, "launch-note") && !opened(&launch, cx));
    // Refused before any step: none is marked as where it stopped.
    assert_eq!(steps_drawn(cx), ["ahead", "ahead", "ahead", "ahead", "ahead"]);
}

/// A Mac with an earlier Kuvo Code, given an app past 0.8.0 by hand: the box refuses the move
/// (0.8.0 moves it) and offers 0.8.0's disk image. That's the one way on, in the box's words,
/// opened in the browser; no Try Again, which would only be refused again.
#[gpui::test]
fn a_move_refused_for_0_8_0_offers_its_download_and_nothing_else(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let first = "This Mac has an earlier Kuvo Code: it moves to Kuvo 0.8.0 first, then updates to this version.";
    let dmg = "https://github.com/serhatandic/kuvo/releases/download/v0.8.0/Kuvo.dmg";
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 1, &[&format!(r#"{{"result":"refused","verdict":"app-07","status":{{{STEPS}}},"message":"{first}","download":{{"label":"Download Kuvo 0.8.0","url":"{dmg}"}}}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert_eq!(line(&launch, cx), "Couldn’t move your sessions");
    assert_eq!(message(&launch, cx).as_deref(), Some(first));
    assert!(shown(cx, "launch-message") && shown(cx, "launch-download") && !shown(cx, "launch-again") && !opened(&launch, cx));
    let offered = launch.read_with(cx, |launch, _| match launch.stage() {
        Stage::Stopped { download, .. } => download.clone().map(|download| download.label),
        _ => None,
    });
    assert_eq!(offered.as_deref(), Some("Download Kuvo 0.8.0"));
    click(cx, "launch-download");
    assert_eq!(cx.opened_url().as_deref(), Some(dmg));
    // Return is the same button: the link again, and the installer isn't asked again.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(dmg));
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert!(shown(cx, "launch-download"));
}

#[gpui::test]
fn an_earlier_kuvo_code_s_sessions_are_moved_and_the_app_opens(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    let dropped = "Your browsing history moves to Kuvo. You’ll need to sign in to websites again.";
    let done = format!(r#"{{"result":"done","verdict":"ours","started":true,"status":{{"dropped":["{dropped}"],{STEPS}}}}}"#);
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, r#"{"step":"done","title":"Starting Kuvo on this Mac","index":5,"of":5}"#, &done]);
    let here = Here::default();
    // (A Mac's own Kuvo that's had its first run, as one moved from an earlier Kuvo Code says
    // it has; all that macOS could ask about allowed already, so nothing else comes up.)
    let moved = StandIn::at(Replies::Never, NOW);
    moved.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    here.answers(&moved);
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    // Done: said in a card of its own, with what wasn't brought along in the box's words, and
    // what macOS will name from now on. No Welcome, and no steps' dots under it.
    assert!(!opened(&launch, cx));
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Said { what: Said::Moved, .. }));
    assert!(shown(cx, "first-run-card") && shown(cx, "launch-dropped") && shown(cx, "launch-helper") && !shown(cx, "first-run-dots"));
    assert_eq!(launch.read_with(cx, |launch, _| launch.moving().map(|moving| moving.dropped.clone())), Some(vec![dropped.into()]));
    // Return opens the app, in their sessions: the first run isn't had again.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings") && !shown(cx, "first-run"));
}

#[gpui::test]
fn a_move_is_a_card_of_its_own_listing_the_box_s_steps_and_where_it_is(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // The app quit while the box moved; it's at its third step of five.
    let at = |step: &str, title: &str, index: u32| format!(r#"{{"verdict":"waits","verb":null,"status":{{"progress":{{"step":"{step}","title":"{title}","index":{index},"of":5}},{STEPS}}}}}"#);
    bundle.says("status", None, 0, &[&at("database", "Bringing your sessions up to date", 3)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(shown(cx, "first-run-card") && shown(cx, "launch-steps") && !shown(cx, "first-run-dots") && !shown(cx, "launch-again"));
    assert_eq!(steps_drawn(cx), ["done", "done", "now", "ahead", "ahead"]);
    assert_eq!(launch.read_with(cx, |launch, _| launch.moving().unwrap().steps[2].1.to_string()), "Bringing your sessions up to date");
    // Past its last step, Kuvo is being started: every step done.
    bundle.says("status", None, 0, &[&at("done", "Starting Kuvo on this Mac", 5)]);
    wait(cx, Duration::from_secs(2));
    assert_eq!(steps_drawn(cx), ["done", "done", "done", "done", "done"]);
}

#[gpui::test]
fn a_move_that_stops_says_where_and_why_in_the_box_s_words_and_tries_again_from_the_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let why = "Kuvo couldn't bring your sessions up to date, so nothing was moved. Try again.";
    bundle.says("status", None, 0, &[&to_move()]);
    let failed = format!(r#"{{"result":"failed","message":"{why}","verdict":"app-07","status":{{"failed":{{"at":1,"step":"database","message":"{why}"}},{STEPS}}}}}"#);
    bundle.says("move", None, 1, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, r#"{"step":"clone","title":"Copying your sessions and settings","index":2,"of":5}"#, &failed]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(line(&launch, cx), "Couldn’t move your sessions");
    assert_eq!(message(&launch, cx).as_deref(), Some(why));
    // Where the box says it stopped, not the last step this window happened to hear of.
    assert_eq!(steps_drawn(cx), ["done", "done", "stopped", "ahead", "ahead"]);
    assert!(shown(cx, "launch-message") && !shown(cx, "launch-note") && shown(cx, "launch-again") && !opened(&launch, cx));
    // Try Again, from the same card: this time it moves.
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, DONE]);
    here.answers(&StandIn::at(Replies::Never, NOW));
    click(cx, "launch-again");
    assert_eq!(verbs(&bundle), ["status", "move", "status", "move"]);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Said { what: Said::Moved, .. }));
    click(cx, "launch-next");
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn a_move_that_stopped_part_way_says_it_couldnt_finish(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let why = "Kuvo was moving your sessions to their new place on this Mac. Try again to finish.";
    bundle.says("status", None, 0, &[&format!(r#"{{"verdict":"stuck","verb":"move","status":{{{STEPS}}}}}"#)]);
    bundle.says("move", None, 1, &[&format!(r#"{{"result":"failed","message":"{why}","verdict":"stuck","status":{{"failed":{{"at":1,"step":"clear","message":"{why}"}},{STEPS}}}}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(line(&launch, cx), "Couldn’t finish moving");
    assert_eq!(steps_drawn(cx), ["done", "done", "done", "done", "stopped"]);
    assert_eq!(message(&launch, cx).as_deref(), Some(why));
}

#[gpui::test]
fn a_mac_with_two_setups_is_told_in_the_box_s_words_before_the_app_opens(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let two = "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: putting them together isn't in this version yet.";
    bundle.says("status", None, 0, &[&format!(r#"{{"verdict":"two","verb":null,"message":"{two}","status":{{}}}}"#)]);
    let here = Here::default();
    here.answers(&StandIn::at(Replies::Never, NOW));
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Said { what: Said::Left(words), .. } if words.as_ref() == two));
    assert!(shown(cx, "launch-message") && !shown(cx, "launch-again") && !opened(&launch, cx));
    click(cx, "launch-next");
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn a_move_still_at_work_from_an_earlier_open_is_drawn_where_it_is_until_its_done(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // The app quit while the box moved: the move went on by itself, and says where it is.
    let waits = |step: &str, title: &str, index: u32| format!(r#"{{"verdict":"waits","verb":null,"status":{{"progress":{{"step":"{step}","title":"{title}","index":{index},"of":12}}}}}}"#);
    bundle.says("status", None, 0, &[&waits("clone", "Copying your sessions and settings", 3)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    // (A box that doesn't list its steps: the one it's at is drawn.)
    assert!(shown(cx, "first-run-card") && shown(cx, "launch-step-3-now") && !shown(cx, "launch-again"));
    assert_eq!(line(&launch, cx), "Moving your sessions · Copying your sessions and settings");
    assert_eq!(launch.read_with(cx, |launch, _| launch.at()), Some((3, 12)));
    // Asked again in a moment: further on, the same card.
    bundle.says("status", None, 0, &[&waits("check", "Checking the copy", 8)]);
    wait(cx, Duration::from_secs(2));
    assert_eq!(line(&launch, cx), "Moving your sessions · Checking the copy");
    assert_eq!(launch.read_with(cx, |launch, _| launch.at()), Some((8, 12)));
    // Done: the box says this Mac's Kuvo is here, and the app opens. `move` was never run by
    // this open of the app: the box's own run finished it.
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    here.answers(&StandIn::at(Replies::Never, NOW));
    wait(cx, Duration::from_secs(2));
    // Said as done, since the move was watched from here; then the app.
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Said { what: Said::Moved, .. }));
    click(cx, "launch-next");
    assert!(opened(&launch, cx));
    assert_eq!(verbs(&bundle), ["status", "status", "status"]);
}

#[gpui::test]
fn a_move_that_goes_on_and_on_is_said_with_try_again_rather_than_waited_for_forever(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"waits","verb":null,"status":{"progress":{"step":"clone","title":"Copying your sessions and settings","index":3,"of":12}}}"#]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    wait(cx, Duration::from_secs(16));
    assert!(!shown(cx, "launch-again") && shown(cx, "launch-step-3-now"));
    wait(cx, Duration::from_secs(6));
    assert_eq!(line(&launch, cx), "Still moving your sessions");
    assert!(shown(cx, "launch-again") && shown(cx, "launch-message"));
    // Nothing but `status` was ever run; Try Again asks from the start.
    assert!(verbs(&bundle).iter().all(|verb| verb == "status"));
    let asked = verbs(&bundle).len();
    click(cx, "launch-again");
    assert_eq!(verbs(&bundle).len(), asked + 1);
    assert!(shown(cx, "launch-step-3-now") && !shown(cx, "launch-again"));
}

#[gpui::test]
fn a_second_open_while_the_first_sets_this_computer_up_waits_for_it_and_says_nothing_of_a_move(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // The first open holds the lock while it sets up; no move, so no step to draw.
    bundle.says("status", None, 0, &[r#"{"verdict":"waits","verb":null,"status":{}}"#]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(!shown(cx, "first-run-card") && !shown(cx, "launch-again") && !shown(cx, "launch-message"));
    assert_eq!(launch.read_with(cx, |launch, _| launch.waiting_words()), "Setting up Kuvo on this Mac…");
    // Done: it opens.
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_secs(2));
    assert!(opened(&launch, cx));
    assert!(verbs(&bundle).iter().all(|verb| verb == "status"));
}

#[gpui::test]
fn a_box_an_earlier_build_still_runs_is_used_while_it_cant_be_moved(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"app-box","verb":"move","status":{}}"#]);
    bundle.says("move", None, 1, &[r#"{"result":"refused","message":"Not in this version yet.","verdict":"app-box","verb":"move","status":{}}"#]);
    let here = Here::default();
    here.answers(&StandIn::at(Replies::Never, NOW));
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings") && !shown(cx, "launch"));
}

#[gpui::test]
fn a_mac_whose_kuvo_is_here_opens_with_no_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    let here = Here::default();
    let box_here = StandIn::at(Replies::Never, NOW);
    here.answers(&box_here);
    let carried_release = installer.clone();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(handed_release(&box_here, &carried_release));
    assert_eq!(here.asked(), 1);
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings") && !shown(cx, "first-run-card"));
}

#[gpui::test]
fn a_mac_whose_kuvo_is_here_but_isnt_running_says_so_quietly(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    // It's waited for a little (at login the two start together), quietly; then its installer
    // starts it once more (`new`), and it's waited for again.
    assert!(!shown(cx, "launch-again") && !shown(cx, "first-run-card"));
    wait(cx, Duration::from_secs(21));
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert!(!shown(cx, "launch-again") && !shown(cx, "first-run-card"));
    wait(cx, Duration::from_secs(21));
    // No welcome for someone who's had it: the window's quiet middle, why, and Try Again.
    assert!(!shown(cx, "first-run-card") && shown(cx, "launch-message") && shown(cx, "launch-again"));
    assert_eq!(message(&launch, cx).as_deref(), Some(NOT_RUNNING));
    // Its helper wasn't in place: `new` starts it (the box's word), still with no card.
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":"new","status":{}}"#]).says("new", None, 0, &[r#"{"result":"nothing","verdict":"ours","started":true,"status":{}}"#]);
    click(cx, "launch-again");
    assert_eq!(verbs(&bundle), ["status", "new", "status", "status", "new"], "(once more for what it offers)");
    assert!(!shown(cx, "first-run-card"));
    here.answers(&StandIn::at(Replies::Never, NOW));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
}

#[gpui::test]
fn a_computer_whose_engine_is_fetched_before_it_s_judged_says_it_s_being_set_up(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // As the real installer goes on a computer with nothing: `status` itself unpacks the release
    // and fetches the engine, then fails offline.
    let offline = "The engine couldn't be downloaded. Check that this Mac is online, then try again.";
    bundle.says("status", None, 1, &[r#"{"step":"checking"}"#, r#"{"step":"engine"}"#, &format!(r#"{{"result":"failed","message":"{offline}"}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(message(&launch, cx).as_deref(), Some(offline));
    assert!(shown(cx, "launch-again"));
    assert_eq!(verbs(&bundle), ["status"]);
    // While it worked, the window's quiet line said so: the steps came as it was still asked.
    launch.update(cx, |launch, cx| {
        launch.show(Stage::Asking, false, cx);
        assert_eq!(launch.waiting_words(), "Setting up Kuvo on this Mac…");
    });
    // A Mac whose Kuvo is here never says so: nothing is set up for whoever sees it.
    let other = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(other.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":null,"status":{}}"#]);
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(launch.read_with(cx, |launch, _| launch.waiting_words()), "Starting…");
}

#[gpui::test]
fn an_installer_that_cant_be_read_is_said_plainly(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 2, &[]).complains("status", "Usage: sh kuvo-install status|new|move");
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    let said = message(&launch, cx).unwrap_or_default();
    assert!(said.starts_with("Kuvo couldn’t be set up on this") && said.contains("Usage: sh kuvo-install"), "{said}");
    assert!(shown(cx, "launch-again"));
    assert_eq!(verbs(&bundle), ["status"]);
}

#[gpui::test]
fn a_build_that_isnt_the_app_in_its_bundle_only_attaches(cx: &mut TestAppContext) {
    // A dev build: this test's own program, in no bundle.
    let dev = Installer::for_app(&std::env::current_exe().unwrap(), None, std::env::temp_dir().as_path());
    assert!(dev.is_err());
    // Nothing here: it says so, and that this build installs nothing. Nothing was installed.
    let here = Here::default();
    let (launch, cx) = open(cx, dev.clone(), &here);
    assert_eq!(message(&launch, cx).as_deref(), Some(NOT_RUNNING));
    assert!(shown(cx, "launch-note") && shown(cx, "launch-again") && !shown(cx, "first-run-card"));
    // A box that's here (set up by Kuvo itself): it attaches, as it always did.
    let box_here = StandIn::at(Replies::Never, NOW);
    here.answers(&box_here);
    click(cx, "launch-again");
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings"));
    // (And offers it nothing: it carries no release.)
    assert!(box_here.seen_at("POST", "kuvo/box/update").is_empty());
}

#[gpui::test]
fn an_installer_that_breaks_under_a_move_is_said_in_the_move_s_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 3, &["not an answer"]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    // The move's own card still: its steps and Try Again.
    assert_eq!(line(&launch, cx), "Couldn’t move your sessions");
    assert!(shown(cx, "launch-steps") && !shown(cx, "launch-note") && shown(cx, "launch-again") && !opened(&launch, cx));
}

#[gpui::test]
fn after_a_move_what_macos_must_allow_kuvo_helper_is_asked_before_the_app_opens(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    let done = format!(r#"{{"result":"done","verdict":"ours","started":true,"status":{{{STEPS}}}}}"#);
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, &done]);
    let here = Here::default();
    // This Mac's own Kuvo, moved, whose helper macOS allows neither yet.
    let moved = StandIn::at(Replies::Never, NOW);
    moved.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    here.answers(&moved);
    let (launch, cx) = open(cx, installer, &here);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Said { what: Said::Moved, .. }));
    // (The step says it next: not this card.)
    assert!(!shown(cx, "launch-helper"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Allow { .. }));
    assert!(shown(cx, "permissions-step") && shown(cx, "permission-screenRecording-open") && !opened(&launch, cx));
    // Return waits while something's asked about; Not Now puts it off and opens the app.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!opened(&launch, cx));
    click(cx, "launch-not-now");
    assert_eq!(moved.seen_at("POST", "kuvo/box/permissions").len(), 3);
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings") && !shown(cx, "permissions-step"));
}

/// The copy of Kuvo Helper that macOS lists is in this very app: the box is told where that is before
/// it has anything asked, also in this step, which comes before the app's own window does.
#[gpui::test]
fn after_a_move_the_box_knows_where_this_app_is_before_macos_is_asked(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let app = bundle.executable().ancestors().nth(3).unwrap().to_owned();
    cx.update(|cx| cx.set_global(kuvo::this_app::ThisApp(app.clone())));
    bundle.says("status", None, 0, &[&to_move()]);
    let done = format!(r#"{{"result":"done","verdict":"ours","started":true,"status":{{{STEPS}}}}}"#);
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, &done]);
    let here = Here::default();
    let moved = StandIn::at(Replies::Never, NOW);
    moved.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    here.answers(&moved);
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Allow { .. }));
    click(cx, "permission-accessibility-open");
    let told: Vec<_> = moved.seen().into_iter().filter(|seen| seen.method == "POST" && matches!(seen.path.as_str(), "kuvo/box/app" | "kuvo/box/permissions")).map(|seen| (seen.path, seen.body.unwrap())).collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!((told[0].0.as_str(), told[0].1["desktop"].as_str()), ("kuvo/box/app", app.to_str()));
    assert_eq!(told[1], ("kuvo/box/permissions".to_owned(), serde_json::json!({ "ask": "accessibility" })));
}

const ATTACHES: &str = r#"{"verdict":"ours","verb":null,"status":{}}"#;
#[gpui::test]
fn launch_hands_its_release_even_to_an_old_box(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[ATTACHES]);
    let box_here = StandIn::at(Replies::Never, NOW);
    box_here.from_before_update_here();
    let here = Here::default();
    here.answers(&box_here);
    let carried_release = installer.clone();
    let (launch, cx) = open(cx, installer, &here);
    assert!(opened(&launch, cx));
    // (One from before it took the release itself still takes it offered: `kuvo/box/update`.)
    assert!(handed_release(&box_here, &carried_release));
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(!shown(cx, "update-now"));
}

const OURS: &str = r#"{"verdict":"ours","verb":null,"status":{}}"#;
const OURS_SWITCHING: &str = r#"{"verdict":"ours","verb":null,"switching":true,"status":{}}"#;

/// The app open on a Mac whose Kuvo runs, with your other computers.
fn running<'a>(cx: &'a mut TestAppContext, folder: &Path) -> (Bundle, Here, StandIn, Entity<Launch>, &'a mut VisualTestContext) {
    let (bundle, installer) = carried(folder);
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    let box_here = StandIn::at(Replies::Never, NOW);
    here.answers(&box_here);
    let (launch, cx) = open(cx, installer, &here);
    assert!(opened(&launch, cx));
    (bundle, here, box_here, launch, cx)
}

fn stops(here: &Here, box_here: &StandIn) {
    here.stops();
    box_here.set_stopped(true);
}

fn runs(here: &Here, box_here: &StandIn) {
    box_here.set_stopped(false);
    here.answers(box_here);
}

fn stands(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> Stands {
    launch.read_with(cx, |launch, cx| launch.home().unwrap().read(cx).this_kuvo().expect("this Mac's Kuvo is looked after").read(cx).stands().clone())
}

/// Long enough for a stop to be said: its wait, and a look either side of it.
const SAID_BY: Duration = Duration::from_secs(STOPPED_AFTER.as_secs() + 6);

#[gpui::test]
fn a_kuvo_that_stops_is_said_once_and_started_from_the_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    stops(&here, &box_here);
    wait(cx, STOPPED_AFTER / 2);
    assert_eq!(stands(&launch, cx), Stands::Away);
    assert!(!shown(cx, "fleet-card"), "it may be back in a moment");
    wait(cx, SAID_BY / 2);
    assert_eq!(stands(&launch, cx), Stands::Stopped);
    assert!(shown(cx, "fleet-card") && shown(cx, "fleet-chip-warning") && shown(cx, "fleet-here-start"));

    // Closed, it stays closed for this stop, and opens from the title bar.
    click(cx, "fleet-chip");
    wait(cx, STOPPED_AFTER * 5);
    assert!(!shown(cx, "fleet-card") && shown(cx, "fleet-chip-warning"));
    click(cx, "fleet-chip");

    // Start Kuvo is the start screen's own way: what's here is asked, then `new` starts it.
    let before = verbs(&bundle).len();
    bundle.says("new", None, 0, &[r#"{"result":"nothing","verdict":"ours","started":true,"status":{}}"#]);
    click(cx, "fleet-here-start");
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert_eq!(verbs(&bundle)[before..], ["status", "new"]);
    assert!(shown(cx, "fleet-card") && shown(cx, "fleet-chip-spinner") && !shown(cx, "fleet-here-start"));
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(1));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert!(opened(&launch, cx));
    assert!(!shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-here-ways"));

    // Another stop is said again.
    if shown(cx, "fleet-card") {
        click(cx, "fleet-chip");
    }
    stops(&here, &box_here);
    wait(cx, SAID_BY);
    assert!(shown(cx, "fleet-card") && shown(cx, "fleet-here-start"));
    // And a Kuvo that's back by itself (its helper, or the person) takes it away.
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(4));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert!(!shown(cx, "fleet-here-ways"));
}

#[gpui::test]
fn a_restart_or_an_update_of_this_mac_s_kuvo_never_opens_the_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    // Restarts, one after another, each back within the time a start may take.
    for _ in 0..3 {
        stops(&here, &box_here);
        wait(cx, STOPPED_AFTER / 2);
        assert_eq!(stands(&launch, cx), Stands::Away);
        runs(&here, &box_here);
        wait(cx, Duration::from_secs(4));
        assert_eq!(stands(&launch, cx), Stands::Running);
        assert!(!shown(cx, "fleet-card"));
    }
    // A slow update: the box's installer says a release is being put in place, however long.
    bundle.says("status", None, 0, &[OURS_SWITCHING]);
    stops(&here, &box_here);
    wait(cx, STOPPED_AFTER * 3);
    assert_eq!(stands(&launch, cx), Stands::Away);
    assert!(!shown(cx, "fleet-card"));
    // It never came back from it: said then.
    bundle.says("status", None, 0, &[OURS]);
    wait(cx, SAID_BY);
    assert_eq!(stands(&launch, cx), Stands::Stopped);
    assert!(shown(cx, "fleet-card"));
}

#[gpui::test]
fn a_kuvo_that_couldnt_start_says_why_and_tries_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    stops(&here, &box_here);
    wait(cx, SAID_BY);
    // The box says why: at once, in its words.
    let full = "This Mac’s disk is full.";
    bundle.says("new", None, 1, &[&format!(r#"{{"result":"failed","message":"{full}"}}"#)]);
    click(cx, "fleet-here-start");
    assert_eq!(stands(&launch, cx), Stands::Failed { why: full.into(), download: None });
    assert!(shown(cx, "fleet-here-why") && shown(cx, "fleet-here-start") && shown(cx, "fleet-chip-warning"));
    // It started and never answered: said once its time is up.
    bundle.says("new", None, 0, &[r#"{"result":"nothing","verdict":"ours","started":true,"status":{}}"#]);
    click(cx, "fleet-here-start");
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert!(!shown(cx, "fleet-here-why"));
    wait(cx, SAID_BY);
    assert_eq!(stands(&launch, cx), Stands::Failed { why: NOT_RUNNING.into(), download: None });
    // Try Again brings it back.
    click(cx, "fleet-here-start");
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(1));
    assert_eq!(stands(&launch, cx), Stands::Running);
}

/// Settings while this Mac's Kuvo is stopped: your computers by name, and nothing it last said of them.
#[gpui::test]
fn settings_shows_nothing_old_while_this_mac_s_kuvo_is_stopped(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    box_here.fleet_phase(0);
    box_here.peer_box("key_devbox").unwrap().set_older(true);
    assert!(opened(&launch, cx));
    let workspace = launch.read_with(cx, |launch, cx| launch.home().unwrap().read(cx).workspace().clone());
    let show = |key: &str, cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers(key, window, cx));
        cx.run_until_parked();
    };
    show("this", cx);
    assert!(shown(cx, "settings-computer-key_devbox") && !shown(cx, "settings-computers-unchecked"));
    assert!(!shown(cx, "kuvo-stopped") && !shown(cx, "settings-computer-here-standing"));

    stops(&here, &box_here);
    wait(cx, SAID_BY);
    click(cx, "fleet-chip");
    assert!(shown(cx, "kuvo-stopped") && shown(cx, "kuvo-stopped-start"));
    assert!(shown(cx, "settings-computers-unchecked") && shown(cx, "settings-computer-here-standing"));
    for key in ["key_devbox", "key_studio", "key_old"] {
        assert!(shown(cx, &format!("settings-computer-{key}")), "{key} is still listed");
        assert!(!shown(cx, &format!("settings-computer-{key}-standing")), "{key}: nothing of how it stood");
    }
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(kuvo::area::Area::Settings).unwrap().read(cx).computers_page().unwrap().clone());
    assert!(page.read_with(cx, |page, _| page.said("notice-update").is_none()), "the update it last spoke of isn't drawn");

    // Started from the page, everything's read again.
    bundle.says("new", None, 0, &[r#"{"result":"nothing","verdict":"ours","started":true,"status":{}}"#]);
    click(cx, "kuvo-stopped-start");
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert!(shown(cx, "kuvo-stopped") && !shown(cx, "kuvo-stopped-start"));
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(1));
    assert!(opened(&launch, cx));
    assert!(!shown(cx, "kuvo-stopped") && !shown(cx, "settings-computers-unchecked"));
}

/// Kuvo here runs and gives no answer: what keeps it starts it again by itself, so it's said only
/// once that didn't help. Restart Kuvo ends that one, and is back once the next one answers.
#[gpui::test]
fn a_kuvo_that_hangs_is_said_once_it_stays_so_and_restarted_from_the_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    // Two minutes of silence, and an answer: started again by itself, and nothing was said.
    box_here.set_hung(true);
    wait(cx, SILENT_AFTER - 2 * ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Running);
    box_here.set_hung(false);
    wait(cx, ASKS_EVERY);
    box_here.set_hung(true);
    wait(cx, SILENT_AFTER - 2 * ASKS_EVERY);
    assert!(stands(&launch, cx) == Stands::Running && !shown(cx, "fleet-card"));
    wait(cx, 3 * ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Silent);
    assert!(shown(cx, "fleet-card") && shown(cx, "fleet-chip-warning") && shown(cx, "fleet-here-start"));

    // It can't be ended: why, and the same again. (That its process runs doesn't take that away.)
    let before = verbs(&bundle).len();
    bundle.says("restart", None, 1, &[r#"{"result":"failed","message":"It can’t be stopped."}"#]);
    click(cx, "fleet-here-start");
    wait(cx, Duration::from_secs(20));
    assert_eq!(stands(&launch, cx), Stands::Failed { why: "It can’t be stopped.".into(), download: None });
    assert_eq!(verbs(&bundle)[before..], ["restart"]);

    // Ended, the next one is waited for as a start is.
    here.stops();
    bundle.says("restart", None, 0, &[r#"{"result":"done"}"#]);
    let before = verbs(&bundle).len();
    click(cx, "fleet-here-start");
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert_eq!(verbs(&bundle)[before..], ["restart", "status", "new"]);
    assert!(shown(cx, "fleet-chip-spinner") && !shown(cx, "fleet-here-start"));
    box_here.set_hung(false);
    here.answers(&box_here);
    wait(cx, Duration::from_secs(1));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert!(!shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-here-ways"));
}

/// One that brings its data over says so, and is never offered a restart in the middle of it.
#[gpui::test]
fn a_kuvo_that_brings_data_over_says_so_and_isnt_restarted(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, _here, box_here, launch, cx) = running(cx, made.path());
    let moving = OURS.replacen('{', r#"{"moving":true,"#, 1);
    bundle.says("status", None, 0, &[&moving]);
    box_here.set_hung(true);
    wait(cx, SILENT_AFTER + ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Moving);
    assert!(shown(cx, "fleet-chip-spinner") && !shown(cx, "fleet-here-start"));
    // It hangs after all; and between that and the press it began again.
    bundle.says("status", None, 0, &[OURS]);
    wait(cx, SILENT_AFTER + ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Silent);
    bundle.says("restart", None, 0, &[r#"{"result":"nothing","moving":true}"#]);
    let before = verbs(&bundle).len();
    click(cx, "fleet-here-start");
    assert_eq!(stands(&launch, cx), Stands::Moving);
    assert_eq!(verbs(&bundle)[before..], ["restart"]);
    box_here.set_hung(false);
    wait(cx, ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Running);
}

/// While a new release is put in place, its silence isn't said; one whose process goes is back as
/// any restart is.
#[gpui::test]
fn a_kuvo_silent_for_an_update_or_ended_meanwhile_isnt_said_to_hang(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    bundle.says("status", None, 0, &[OURS_SWITCHING]);
    box_here.set_hung(true);
    wait(cx, SILENT_AFTER * 2);
    assert!(stands(&launch, cx) == Stands::Running && !shown(cx, "fleet-card"));
    bundle.says("status", None, 0, &[OURS]);
    wait(cx, SILENT_AFTER + ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Silent);
    stops(&here, &box_here);
    wait(cx, Duration::from_secs(2));
    assert_eq!(stands(&launch, cx), Stands::Away);
    box_here.set_hung(false);
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(4));
    assert_eq!(stands(&launch, cx), Stands::Running);
}

/// What the installer says on Linux and Windows, where no Kuvo Helper keeps Kuvo: it names how to start
/// one that's down, and nothing for one that runs.
const MACHINE: &str = r#"{"verdict":"machine","verb":null,"status":{}}"#;
const MACHINE_DOWN: &str = r#"{"verdict":"machine","verb":"new","status":{}}"#;
const MACHINE_SWITCHING: &str = r#"{"verdict":"machine","verb":null,"switching":true,"status":{}}"#;
const MACHINE_STARTED: &str = r#"{"result":"done","verdict":"machine","started":true}"#;

#[gpui::test]
fn on_linux_and_windows_a_kuvo_that_stops_is_started_from_the_same_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    let home = launch.read_with(cx, |launch, _| launch.home().unwrap().clone());
    let typed = |cx: &mut VisualTestContext| home.read_with(cx, |home, cx| home.workspace().read(cx).landing().read(cx).field().read(cx).text().to_owned());
    cx.simulate_input("fix the sign-up form");

    // It's down for a new release, or something else here is bringing it back: nothing is said.
    stops(&here, &box_here);
    for says in [MACHINE_SWITCHING, MACHINE] {
        bundle.says("status", None, 0, &[says]);
        wait(cx, STOPPED_AFTER * 3);
        assert_eq!(stands(&launch, cx), Stands::Away);
        assert!(!shown(cx, "fleet-card"));
    }
    bundle.says("status", None, 0, &[MACHINE_DOWN]);
    wait(cx, SAID_BY);
    assert_eq!(stands(&launch, cx), Stands::Stopped);
    assert!(shown(cx, "fleet-card") && shown(cx, "fleet-chip-warning") && shown(cx, "fleet-here-start"));

    // It can't start: why, and Try Again asks and tries again.
    bundle.says("new", None, 1, &[r#"{"result":"failed","verdict":"machine","message":"It was started, but didn’t answer."}"#]);
    for _ in 0..2 {
        let before = verbs(&bundle).len();
        click(cx, "fleet-here-start");
        assert_eq!(stands(&launch, cx), Stands::Failed { why: "It was started, but didn’t answer.".into(), download: None });
        assert_eq!(verbs(&bundle)[before..], ["status", "new"]);
        assert!(shown(cx, "fleet-here-why") && shown(cx, "fleet-here-start"));
    }

    // Another window is starting it: that's waited for, and nothing is said to be wrong.
    bundle.says("new", None, 4, &[r#"{"result":"waits","verdict":"machine","message":"Kuvo is being started already."}"#]);
    click(cx, "fleet-here-start");
    wait(cx, Duration::from_secs(5));
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert!(shown(cx, "fleet-chip-spinner") && !shown(cx, "fleet-here-start"));
    bundle.says("status", None, 0, &[MACHINE]);
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(3));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert!(!shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-here-ways"));

    // Stopped once more, and started from here.
    if shown(cx, "fleet-card") {
        click(cx, "fleet-chip");
    }
    stops(&here, &box_here);
    bundle.says("status", None, 0, &[MACHINE_DOWN]).says("new", None, 0, &[MACHINE_STARTED]);
    wait(cx, SAID_BY);
    let before = verbs(&bundle).len();
    click(cx, "fleet-here-start");
    assert_eq!(verbs(&bundle)[before..], ["status", "new"]);
    runs(&here, &box_here);
    wait(cx, Duration::from_secs(1));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert_eq!(launch.read_with(cx, |launch, _| launch.home().unwrap().entity_id()), home.entity_id(), "the app goes on where it was");
    assert_eq!(typed(cx), "fix the sign-up form");
}

/// One that hangs there is ended, and the next, which its keeper starts, is waited for.
#[gpui::test]
fn on_linux_and_windows_a_kuvo_that_hangs_is_restarted_from_the_same_card(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, here, box_here, launch, cx) = running(cx, made.path());
    bundle.says("status", None, 0, &[MACHINE_SWITCHING]);
    box_here.set_hung(true);
    wait(cx, SILENT_AFTER + ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Running, "nothing is said during an update");
    bundle.says("status", None, 0, &[MACHINE]);
    wait(cx, SILENT_AFTER + ASKS_EVERY);
    assert_eq!(stands(&launch, cx), Stands::Silent);
    here.stops();
    bundle.says("restart", None, 0, &[r#"{"result":"done"}"#]);
    let before = verbs(&bundle).len();
    click(cx, "fleet-here-start");
    wait(cx, Duration::from_secs(10));
    assert_eq!(stands(&launch, cx), Stands::Starting);
    assert_eq!(verbs(&bundle)[before..], ["restart", "status"]);
    box_here.set_hung(false);
    here.answers(&box_here);
    wait(cx, Duration::from_secs(1));
    assert_eq!(stands(&launch, cx), Stands::Running);
    assert!(!shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-here-ways"));
}

const ASKS: &str = r#""startFresh":{"title":"Start fresh on this Mac?","says":["Kuvo opens empty, without your sessions and bots.","Nothing is deleted."],"confirm":"Start Fresh"}"#;

fn failed_move() -> String {
    format!(r#"{{"result":"failed","message":"Kuvo couldn't move your sessions this time.","verdict":"app-07",{ASKS},"status":{{{STEPS}}}}}"#)
}

/// What a move can't get past is left behind only on the person's word: asked first, gone back from,
/// and then a new Kuvo is set up and opens.
#[gpui::test]
fn a_move_that_fails_offers_to_start_fresh_beside_try_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 1, &[&failed_move()]);
    bundle.says("fresh", Some(1), 1, &[&format!(r#"{{"result":"failed","message":"This Mac is full.",{ASKS}}}"#)]);
    bundle.says("fresh", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(shown(cx, "launch-again") && shown(cx, "launch-fresh"));
    // Return is Try Again's, not this.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle), ["status", "move", "status", "move"]);
    click(cx, "launch-fresh");
    assert!(shown(cx, "launch-fresh-says") && !shown(cx, "launch-again") && !shown(cx, "launch-steps"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "launch-steps") && shown(cx, "launch-again") && !shown(cx, "launch-fresh-says"));
    click(cx, "launch-fresh");
    click(cx, "launch-fresh-back");
    assert!(shown(cx, "launch-again"));
    assert_eq!(verbs(&bundle).len(), 4, "nothing ran on the question alone");
    // It failed as well: said why, and asked again if it's wanted again.
    click(cx, "launch-fresh");
    click(cx, "launch-fresh-go");
    assert_eq!(line(&launch, cx), "Couldn’t start fresh");
    assert_eq!(message(&launch, cx).as_deref(), Some("This Mac is full."));
    assert!(shown(cx, "launch-again") && shown(cx, "launch-fresh") && !shown(cx, "launch-fresh-says"));
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    click(cx, "launch-fresh");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle)[4..], ["fresh", "fresh"]);
    assert!(opened(&launch, cx));
    assert!(shown(cx, "first-run"));
}

/// An installer that ends without a word (killed, or the Mac short of memory) can't offer it: the box is
/// asked once that's drawn. So it is where a Kuvo just moved never answers.
#[gpui::test]
fn starting_fresh_is_offered_where_the_move_ended_without_a_word_or_its_kuvo_never_answers(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", Some(1), 0, &[&to_move()]);
    bundle.says("status", None, 0, &[&format!(r#"{{"verdict":"stuck","verb":"move",{ASKS},"status":{{{STEPS}}}}}"#)]);
    bundle.says("move", Some(1), 3, &["not an answer"]);
    bundle.says("move", None, 0, &[DONE]);
    bundle.says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(line(&launch, cx), "Couldn’t move your sessions");
    assert!(shown(cx, "launch-fresh"));
    // Tried again it's done, but doesn't come up. Nothing is offered while it's waited for.
    click(cx, "launch-again");
    wait(cx, Duration::from_secs(30));
    assert!(!shown(cx, "launch-fresh"));
    for _ in 0..4 {
        wait(cx, Duration::from_secs(60));
    }
    assert_eq!(line(&launch, cx), "Kuvo didn’t start");
    assert!(shown(cx, "launch-again") && shown(cx, "launch-fresh"));
}

#[gpui::test]
fn a_move_that_waits_for_the_mac_s_password_says_so_until_its_given(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let at = |waits: &str| format!(r#"{{"verdict":"waits","verb":null,"status":{{"progress":{{"step":"check","title":"Checking nothing is missing","index":4,"of":5{waits}}},{STEPS}}}}}"#);
    bundle.says("status", None, 0, &[&at(r#","waits":"Kuvo is waiting for you.""#)]);
    let here = Here::default();
    let (_launch, cx) = open(cx, installer, &here);
    assert!(shown(cx, "launch-waits") && !shown(cx, "launch-fresh"));
    bundle.says("status", None, 0, &[&at("")]);
    wait(cx, Duration::from_secs(2));
    assert!(!shown(cx, "launch-waits") && shown(cx, "launch-steps"));
}
