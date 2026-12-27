//! The app opening on a computer, as someone meets it: a new Mac set up behind the first minutes, one
//! whose Kuvo is here already, an earlier Kuvo Code's sessions moved or not, a box that doesn't start,
//! and a build that never installs. The installer is a stand-in (a shell script in a bundle of the
//! test's own, saying what each test tells it to) and so is the box: nothing real is installed,
//! started or reached. Clicks and keys go through the window; waiting is on the test's own clock.

#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::launch::{Attached, Launch, Opens, Stage};
use kuvo::opening::{Opening, Step as At};
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::permissions::Permissions;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::this_kuvo::{ASKS_EVERY, SILENT_AFTER, STOPPED_AFTER, Stands};
use kuvo::workspace::BoxState;
use kuvo::yours::{self, Change, FirstMinutes};
use kuvo_box::install::stand_in::Bundle;
use kuvo_box::install::{Installer, OnlyAttaches, Progress, Step, Verb};
use kuvo_ui::{Appearance, Theme};

mod support;
use support::run_for;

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

/// The app opened on a device it was used on before.
fn open_again<'a>(cx: &'a mut TestAppContext, installer: Result<Installer, OnlyAttaches>, here: &Here) -> (Entity<Launch>, &'a mut VisualTestContext) {
    cx.update(|cx| yours::change(Change::Welcomed, cx));
    open(cx, installer, here)
}

/// Opened on a device where Kuvo was never open, unless a test says so first.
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

/// The first minutes, wherever they are now: in the window by themselves, or over the app.
fn opening(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> Option<Entity<Opening>> {
    launch.read_with(cx, |launch, cx| {
        let in_app = || launch.home().and_then(|home| home.read(cx).workspace().read(cx).opening().cloned());
        launch.opening().cloned().or_else(in_app)
    })
}

/// All that's said on the screen that's there, buttons too (none where it's not such a screen).
fn words(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> Vec<String> {
    opening(launch, cx).map(|opening| opening.read_with(cx, |opening, _| opening.words())).unwrap_or_default()
}

fn at(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> Option<At> {
    opening(launch, cx).map(|opening| opening.read_with(cx, |opening, _| opening.step()))
}

/// The app as it opened, read at once (nothing here follows a box on a thread).
fn opened(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> bool {
    let Some(home) = launch.read_with(cx, |launch, _| launch.home().cloned()) else { return false };
    home.update_in(cx, |home, _, cx| {
        // (As the app starts, its box hasn't said yet whether the first minutes were had.)
        home.workspace().clone().update(cx, |workspace, cx| {
            if workspace.box_state() == &BoxState::Connecting {
                workspace.await_box(cx);
            }
        });
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    true
}

/// Whether the window is the app's, with nothing over it any more.
fn in_app(launch: &Entity<Launch>, cx: &mut VisualTestContext) -> bool {
    let opened = opened(launch, cx);
    run_for(cx, 0.5);
    opened && shown(cx, "column-settings") && !shown(cx, "opening")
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

/// A Mac's own Kuvo that was moved from an earlier Kuvo Code: its first run was had there, and
/// macOS allows its helper what it needs.
fn moved_kuvo() -> StandIn {
    let moved = StandIn::at(Replies::Never, NOW);
    moved.set_permissions(|permissions| *permissions = Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..Permissions::nothing_allowed() });
    moved
}

/// What reaching this computer's Kuvo says when it isn't answering (`kuvo_box::place`'s words).
const NOT_RUNNING: &str = "Kuvo on this Mac isn't running.";
/// How long these tests' window waits on something else at work before it says so.
const WAITS: Duration = Duration::from_secs(20);
const FRESH: &str = r#"{"verdict":"fresh","verb":"new","status":{}}"#;
const DONE: &str = r#"{"result":"done","verdict":"ours","started":true,"status":{}}"#;
const OURS: &str = r#"{"verdict":"ours","verb":null,"status":{}}"#;
/// A move's steps as the box lists them ahead of where it is (`kuvo/box/rehome`'s `steps`).
const STEPS: &str = r#""steps":[{"step":"plan","title":"Checking this Mac"},{"step":"clone","title":"Copying your sessions and settings"},{"step":"database","title":"Bringing your sessions up to date"},{"step":"check","title":"Checking nothing is missing"},{"step":"clear","title":"Finishing up"}]"#;

const WELCOME_BACK: &str = "I’m Chief, and I’m new here. Your sessions, bots and settings are moving in, which takes a few minutes.";
const STILL_STARTING: &str = "Kuvo on this Mac isn't running. It may still be starting. Try again in a moment.";
const TRY_AGAIN: [&str; 2] = ["Copy Details", "Try Again"];

/// What `status` says of an earlier Kuvo Code's sessions to move.
fn to_move() -> String {
    format!(r#"{{"verdict":"app-07","verb":"move","status":{{{STEPS}}}}}"#)
}

/// What it says while the box moves by itself, begun by an earlier open of the app.
fn moving(step: &str, title: &str, index: u32, of: u32) -> String {
    format!(r#"{{"verdict":"waits","verb":null,"status":{{"progress":{{"step":"{step}","title":"{title}","index":{index},"of":{of}}}}}}}"#)
}

/// A headline and what's said under it, then what can be done about it.
fn says<'a>(title: &'a str, why: &'a str, ways: &[&'a str]) -> Vec<&'a str> {
    [title, why].into_iter().chain(ways.iter().copied()).collect()
}

/// The example is there from the window's first frame, the app is made behind it, and the plans
/// come as soon as they're wanted.
#[gpui::test]
fn a_new_mac_is_set_up_behind_the_example(cx: &mut TestAppContext) {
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
    assert!(handed_release(&box_here, &carried_release));
    assert!(opened(&launch, cx));
    run_for(cx, 0.3);
    assert_eq!(at(&launch, cx), Some(At::Hello));
    assert!(shown(cx, "opening") && shown(cx, "opening-skip") && !shown(cx, "column-settings"));
    // Skipped from the first moment on; nobody's had the first minutes until they went on from there.
    cx.simulate_keystrokes("escape");
    run_for(cx, 1.5);
    assert_eq!(at(&launch, cx), Some(At::Plans));
    assert!(shown(cx, "opening-says") && !box_here.welcomed());
}

#[gpui::test]
fn a_wiped_mac_waits_for_reinstall_without_attaching(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"fresh","verb":null,"offer":"reinstall-local","status":{}}"#]);
    let here = Here::default();
    let (launch, cx) = open_again(cx, installer, &here);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::ReinstallOffered));
    assert_eq!(words(&launch, cx), says("Kuvo was wiped from this Mac.", "Your last computer was removed and its Kuvo data was erased. Reinstall Kuvo to start a new setup.", &["Reinstall Kuvo"]));
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(!opened(&launch, cx));
    assert_eq!(here.asked(), 0);
}

/// Nothing runs until it's chosen, then the installer's `new` sets it up and it starts. It's a new
/// Kuvo, so it begins with the plans, though this device knew the one before.
#[gpui::test]
fn a_wiped_mac_reinstalls_on_your_word(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"fresh","verb":null,"offer":"reinstall-local","status":{}}"#]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open_again(cx, installer, &here);
    run_for(cx, 1.);
    assert_eq!(verbs(&bundle), ["status"]);
    click(cx, "opening-reinstall");
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert_eq!(words(&launch, cx), says("Setting Kuvo up again.", "This takes a moment.", &["Setting up Kuvo on this Mac"]));
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
    assert_eq!(at(&launch, cx), Some(At::Plans));
}

/// The example says what Kuvo does meanwhile only while it does, and then that it's done.
#[gpui::test]
fn setting_up_is_said_under_the_example_while_it_goes_on(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert!(matches!(launch.read_with(cx, |launch, _| launch.stage().clone()), Stage::Starting));
    // (Not over him, while he's near.)
    assert!(!shown(cx, "opening-setup"));
    run_for(cx, 5.);
    assert!(shown(cx, "opening-setup") && !shown(cx, "launch-starting"));
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    run_for(cx, 1.);
    assert!(opened(&launch, cx) && shown(cx, "opening-setup"));
    run_for(cx, 2.5);
    assert!(!shown(cx, "opening-setup"));
    assert_eq!(at(&launch, cx), Some(At::Hello));
}

/// Closed halfway, the window opens where it was left.
#[gpui::test]
fn first_minutes_left_halfway_go_on_where_they_were(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    cx.update(|cx| yours::change(Change::FirstMinutes(FirstMinutes::Plans), cx));
    let (launch, cx) = open(cx, installer.clone(), &here);
    assert_eq!(at(&launch, cx), Some(At::Plans));
    // The code's screen as well: it's there before there's a Kuvo to ask with one.
    cx.update(|_, cx| yours::change(Change::FirstMinutes(FirstMinutes::Join), cx));
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(at(&launch, cx), Some(At::Screen));
    assert_eq!(words(&launch, cx)[0], "Join your computers.");
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
    let asks = opening(&launch, cx).expect("the code's screen").read_with(cx, |opening, _| opening.join_form().is_some());
    assert!(asks);
}

/// Kuvo was quit from its tray: opening the app starts it, and nothing reads as being set up anew.
#[gpui::test]
fn opening_the_app_starts_a_kuvo_that_was_quit(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"machine","verb":"new","status":{}}"#]).says("new", None, 0, &[r#"{"result":"done","verdict":"machine","started":true}"#]);
    let here = Here::default();
    let (launch, cx) = open_again(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert_eq!(launch.read_with(cx, |launch, _| launch.waiting_words()), "Starting…");
    assert!(shown(cx, "launch-starting") && !shown(cx, "opening"));
    here.answers(&moved_kuvo());
    wait(cx, Duration::from_millis(500));
    assert!(in_app(&launch, cx));
}

#[gpui::test]
fn a_box_that_takes_a_moment_to_start_is_waited_for(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 0, &[DONE]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    wait(cx, Duration::from_secs(3));
    assert!(!opened(&launch, cx) && at(&launch, cx) == Some(At::Hello));
    // Its server is up: the next ask finds it.
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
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
    assert!(words(&launch, cx).is_empty());
    wait(cx, Duration::from_secs(61));
    assert_eq!(words(&launch, cx), says("Kuvo didn’t start.", STILL_STARTING, &TRY_AGAIN));
    // Try Again asks the installer from the start: by now it says the box is there, and only
    // attaches. Whoever is new here goes on with their plans.
    bundle.says("status", None, 0, &[OURS]);
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    run_for(cx, 1.);
    click(cx, "opening-try-again");
    assert_eq!(verbs(&bundle), ["status", "new", "new", "status", "status"], "(once for what it offers)");
    assert!(opened(&launch, cx));
    assert_eq!(at(&launch, cx), Some(At::Plans));
}

#[gpui::test]
fn what_the_box_refuses_is_said_in_its_words_with_try_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let offline = "The engine couldn't be downloaded. Check that this Mac is online, then try again.";
    bundle.says("status", None, 0, &[FRESH]).says("new", None, 1, &[r#"{"step":"engine"}"#, &format!(r#"{{"result":"failed","message":"{offline}"}}"#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(words(&launch, cx), says("Kuvo couldn’t be set up.", offline, &TRY_AGAIN));
    // What's copied says what went wrong and on which Kuvo and system: nothing of the person's.
    run_for(cx, 1.);
    click(cx, "opening-copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
    assert!(copied.starts_with("Kuvo ") && copied.ends_with(&format!("Kuvo couldn’t be set up.\n{offline}")), "{copied}");
    assert_eq!(words(&launch, cx)[2], "Copied");
    run_for(cx, 2.2);
    assert_eq!(words(&launch, cx)[2], "Copy Details");
    // Return is Try Again. Online by then: it's made, and goes on with the plans.
    bundle.says("new", None, 0, &[DONE]);
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle), ["status", "new", "status", "new"]);
    assert!(opened(&launch, cx));
    assert_eq!(at(&launch, cx), Some(At::Plans));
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
    // He welcomes them back first, as he'd greet anyone.
    assert!(words(&launch, cx).is_empty() && at(&launch, cx) == Some(At::Hello));
    run_for(cx, 3.);
    // (Refused before any step: none is said to be where it stopped.)
    assert_eq!(words(&launch, cx), says("Your sessions couldn’t be moved.", not_yet, &TRY_AGAIN));
    assert!(!opened(&launch, cx));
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
    cx.simulate_keystrokes("escape");
    run_for(cx, 1.);
    assert_eq!(words(&launch, cx), says("Your sessions couldn’t be moved.", first, &["Copy Details", "Download Kuvo 0.8.0"]));
    click(cx, "opening-download");
    assert_eq!(cx.opened_url().as_deref(), Some(dmg));
    // Return is the same button: the link again, and the installer isn't asked again.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(dmg));
    assert_eq!(verbs(&bundle), ["status", "move"]);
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
    here.answers(&moved_kuvo());
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert!(opened(&launch, cx));
    run_for(cx, 4.);
    // Who came along by name, how much, and what didn't in the box's words. Nothing about macOS,
    // which allows all of it already.
    let said = words(&launch, cx);
    assert_eq!(said[0], "Everyone’s here.");
    assert!(said[1].contains(" bots, ") && said[1].ends_with(" projects came along."), "{said:?}");
    assert!(said.contains(&"Mira".to_owned()) && said.contains(&dropped.to_owned()) && said.last().unwrap() == "Open Kuvo", "{said:?}");
    assert!(shown(cx, "opening-dropped"));
    // Return opens the app, with their sessions: no plans, and the first minutes don't come again.
    cx.simulate_keystrokes("enter");
    assert!(in_app(&launch, cx));
    assert!(cx.update(|_, cx| yours::now(cx).welcomed));
}

/// Whoever comes from an earlier Kuvo Code isn't walked through what macOS allows: its helper is
/// asked for when an agent needs it, and that's said here.
#[gpui::test]
fn after_a_move_it_s_said_that_macos_may_ask_again_and_nothing_is_asked(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, DONE]);
    let here = Here::default();
    let moved = moved_kuvo();
    moved.set_permissions(|permissions| *permissions = Permissions::nothing_allowed());
    here.answers(&moved);
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("escape");
    assert!(opened(&launch, cx));
    run_for(cx, 1.);
    assert_eq!(words(&launch, cx).last().unwrap(), "macOS may ask again for what you allowed before: Kuvo Helper runs your agents now.");
    click(cx, "opening-go-on");
    assert!(in_app(&launch, cx));
    assert!(moved.seen_at("POST", "kuvo/box/permissions").is_empty());
}

#[gpui::test]
fn a_move_says_which_step_it_s_at_and_what_has_a_new_place(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // The app quit while the box moved: the move went on by itself, and says where it is.
    bundle.says("status", None, 0, &[&moving("database", "Bringing your sessions up to date", 3, 5)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("escape");
    run_for(cx, 1.);
    assert_eq!(words(&launch, cx), ["Welcome back.", WELCOME_BACK, "Bringing your sessions up to date", "3 of 5"]);
    // Asked again in a moment: further on, on the same screen.
    bundle.says("status", None, 0, &[&moving("check", "Checking nothing is missing", 4, 5)]);
    wait(cx, Duration::from_secs(2));
    assert_eq!(words(&launch, cx)[2..], ["Checking nothing is missing", "4 of 5"]);
    // Past its last step, Kuvo is being started: there's no step to count.
    bundle.says("status", None, 0, &[&moving("done", "Starting Kuvo on this Mac", 5, 5)]);
    wait(cx, Duration::from_secs(2));
    assert_eq!(words(&launch, cx)[2..], ["Starting Kuvo on this Mac"]);
    // Done: the box says this Mac's Kuvo is here. `move` was never run by this open of the app; it's
    // said as done, since it was watched from here.
    bundle.says("status", None, 0, &[OURS]);
    here.answers(&moved_kuvo());
    wait(cx, Duration::from_secs(2));
    assert!(opened(&launch, cx));
    assert_eq!(words(&launch, cx)[0], "Everyone’s here.");
    assert!(verbs(&bundle).iter().all(|verb| verb == "status"));
    click(cx, "opening-go-on");
    assert!(in_app(&launch, cx));
}

#[gpui::test]
fn a_move_that_stops_says_where_and_why_in_the_box_s_words_and_tries_again(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let why = "Kuvo couldn't bring your sessions up to date, so nothing was moved. Try again.";
    bundle.says("status", None, 0, &[&to_move()]);
    let failed = format!(r#"{{"result":"failed","message":"{why}","verdict":"app-07","status":{{"failed":{{"at":1,"step":"database","message":"{why}"}},{STEPS}}}}}"#);
    bundle.says("move", None, 1, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, r#"{"step":"clone","title":"Copying your sessions and settings","index":2,"of":5}"#, &failed]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    run_for(cx, 4.);
    // Where the box says it stopped, not the last step this window happened to hear of.
    let stopped_at = "It stopped at step 3 of 5: Bringing your sessions up to date";
    assert_eq!(words(&launch, cx), says("Your sessions couldn’t be moved.", why, &["Copy Details", "Try Again", stopped_at]));
    assert!(!opened(&launch, cx));
    // Tried again, it moves.
    bundle.says("move", None, 0, &[r#"{"step":"plan","title":"Checking this Mac","index":1,"of":5}"#, DONE]);
    here.answers(&moved_kuvo());
    click(cx, "opening-try-again");
    assert_eq!(verbs(&bundle), ["status", "move", "status", "move"]);
    assert!(opened(&launch, cx));
    assert_eq!(words(&launch, cx)[0], "Everyone’s here.");
    run_for(cx, 1.);
    click(cx, "opening-go-on");
    assert!(in_app(&launch, cx));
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
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(words(&launch, cx), says("The move couldn’t be finished.", why, &["Copy Details", "Try Again", "It stopped at step 5 of 5: Finishing up"]));
}

#[gpui::test]
fn a_mac_with_two_setups_is_told_in_the_box_s_words_before_the_app_opens(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let two = "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: putting them together isn't in this version yet.";
    bundle.says("status", None, 0, &[&format!(r#"{{"verdict":"two","verb":null,"message":"{two}","status":{{}}}}"#)]);
    let here = Here::default();
    here.answers(&moved_kuvo());
    // (Also said to whoever has used the app on this device.)
    let (launch, cx) = open_again(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(opened(&launch, cx));
    assert_eq!(words(&launch, cx), says("Your earlier sessions stay where they are.", two, &["Open Kuvo"]));
    run_for(cx, 1.);
    click(cx, "opening-go-on");
    assert!(in_app(&launch, cx));
}

#[gpui::test]
fn a_move_that_goes_on_and_on_is_said_with_try_again_rather_than_waited_for_forever(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&moving("clone", "Copying your sessions and settings", 3, 12)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("escape");
    wait(cx, Duration::from_secs(16));
    assert_eq!(words(&launch, cx)[3], "3 of 12");
    wait(cx, Duration::from_secs(6));
    assert_eq!(words(&launch, cx), says("Your sessions are still moving in.", "It’s taking longer than expected, and goes on by itself. Try Again shows where it is.", &TRY_AGAIN));
    // Nothing but `status` was ever run; Try Again asks from the start.
    assert!(verbs(&bundle).iter().all(|verb| verb == "status"));
    let asked = verbs(&bundle).len();
    run_for(cx, 1.);
    click(cx, "opening-try-again");
    assert_eq!(verbs(&bundle).len(), asked + 1);
    assert_eq!(words(&launch, cx), ["Your sessions are moving in.", "This takes a few minutes.", "Copying your sessions and settings", "3 of 12"]);
}

#[gpui::test]
fn a_second_open_while_the_first_sets_this_computer_up_waits_for_it_and_says_nothing_of_a_move(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    // The first open holds the lock while it sets up; no move, so no step to say.
    bundle.says("status", None, 0, &[r#"{"verdict":"waits","verb":null,"status":{}}"#]);
    let here = Here::default();
    let (launch, cx) = open_again(cx, installer, &here);
    assert!(!shown(cx, "opening"));
    assert_eq!(launch.read_with(cx, |launch, _| launch.waiting_words()), "Setting up Kuvo on this Mac…");
    // Done: it opens.
    bundle.says("status", None, 0, &[OURS]);
    here.answers(&moved_kuvo());
    wait(cx, Duration::from_secs(2));
    assert!(in_app(&launch, cx));
    assert!(verbs(&bundle).iter().all(|verb| verb == "status"));
}

/// The move can't be made, and the Kuvo that's here answers all the same: nothing is said of it, and
/// whoever was just welcomed back gets their app.
#[gpui::test]
fn a_box_an_earlier_build_still_runs_is_used_while_it_cant_be_moved(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[r#"{"verdict":"app-box","verb":"move","status":{}}"#]);
    bundle.says("move", None, 1, &[r#"{"result":"refused","message":"Not in this version yet.","verdict":"app-box","verb":"move","status":{}}"#]);
    let here = Here::default();
    here.answers(&moved_kuvo());
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status", "move"]);
    assert!(opened(&launch, cx));
    run_for(cx, 3.);
    assert!(in_app(&launch, cx));
}

#[gpui::test]
fn a_mac_whose_kuvo_is_here_opens_with_nothing_over_the_app(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    let box_here = moved_kuvo();
    here.answers(&box_here);
    let carried_release = installer.clone();
    let (launch, cx) = open_again(cx, installer, &here);
    assert_eq!(verbs(&bundle), ["status"]);
    assert!(handed_release(&box_here, &carried_release));
    assert_eq!(here.asked(), 1);
    assert!(opened(&launch, cx));
    assert!(shown(cx, "column-settings") && !shown(cx, "opening"));
}

/// Nothing on this device says so, but its Kuvo has been used: the app comes as soon as it says that.
#[gpui::test]
fn a_kuvo_that_was_used_before_says_so_where_this_device_doesnt(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(at(&launch, cx), Some(At::Hello));
    here.answers(&moved_kuvo());
    wait(cx, Duration::from_millis(500));
    assert!(opened(&launch, cx));
    assert!(in_app(&launch, cx));
    assert!(cx.update(|_, cx| yours::now(cx).welcomed));
}

#[gpui::test]
fn a_mac_whose_kuvo_is_here_but_isnt_running_says_so_once_its_been_waited_for(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    let (launch, cx) = open_again(cx, installer, &here);
    // It's waited for a little (at login the two start together), quietly; then its installer
    // starts it once more (`new`), and it's waited for again.
    assert!(shown(cx, "launch-starting") && !shown(cx, "opening"));
    wait(cx, Duration::from_secs(21));
    assert_eq!(verbs(&bundle), ["status", "new"]);
    assert!(!shown(cx, "opening"));
    wait(cx, Duration::from_secs(21));
    assert_eq!(words(&launch, cx), says("Kuvo didn’t start.", STILL_STARTING, &TRY_AGAIN));
    // Its helper wasn't in place: `new` starts it (the box's word). Whoever has used the app gets it
    // back, without the example or the plans.
    bundle.says("status", None, 0, &[r#"{"verdict":"ours","verb":"new","status":{}}"#]).says("new", None, 0, &[r#"{"result":"nothing","verdict":"ours","started":true,"status":{}}"#]);
    run_for(cx, 1.);
    click(cx, "opening-try-again");
    assert_eq!(verbs(&bundle), ["status", "new", "status", "status", "new"], "(once for what it offers)");
    assert_eq!(words(&launch, cx), says("Kuvo didn’t start.", "I’m trying again.", &["Starting Kuvo on this Mac"]));
    here.answers(&moved_kuvo());
    wait(cx, Duration::from_millis(500));
    assert!(in_app(&launch, cx));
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
    let (launch, cx) = open(cx, installer.clone(), &here);
    assert_eq!(words(&launch, cx), says("Kuvo couldn’t be set up.", offline, &TRY_AGAIN));
    assert_eq!(verbs(&bundle), ["status"]);
    // To whoever has used the app the window's quiet line says so meanwhile, and only then.
    bundle.says("status", None, 0, &[r#"{"verdict":"waits","verb":null,"status":{}}"#]);
    let (launch, cx) = open_again(cx, installer, &here);
    launch.update_in(cx, |launch, window, cx| {
        launch.begin(window, cx);
        assert_eq!(launch.waiting_words(), "Starting…");
        launch.progress(Progress::Step(Step { step: "engine".into(), ..Step::default() }), window, cx);
        assert_eq!(launch.waiting_words(), "Setting up Kuvo on this Mac…");
    });
}

#[gpui::test]
fn an_installer_that_cant_be_read_is_said_plainly(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 2, &[]).complains("status", "Usage: sh kuvo-install status|new|move");
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    assert_eq!(words(&launch, cx), says("Kuvo couldn’t be set up.", "Its installer said: Usage: sh kuvo-install status|new|move", &TRY_AGAIN));
    assert_eq!(verbs(&bundle), ["status"]);
}

#[gpui::test]
fn a_build_that_isnt_the_app_in_its_bundle_only_attaches(cx: &mut TestAppContext) {
    // A dev build: this test's own program, in no bundle.
    let dev = Installer::for_app(&std::env::current_exe().unwrap(), None, std::env::temp_dir().as_path());
    let why = dev.as_ref().err().expect("it installs nothing").0.clone();
    // Nothing here: it says so, and that this build installs nothing. Nothing was installed.
    let here = Here::default();
    let (launch, cx) = open(cx, dev, &here);
    assert_eq!(words(&launch, cx), says("Kuvo isn’t running.", &format!("{NOT_RUNNING} {why}"), &TRY_AGAIN));
    // A box that's here (set up by Kuvo itself): it attaches, as it always did.
    let box_here = moved_kuvo();
    here.answers(&box_here);
    run_for(cx, 1.);
    click(cx, "opening-try-again");
    assert!(opened(&launch, cx));
    assert!(in_app(&launch, cx));
    // (And offers it nothing: it carries no release.)
    assert!(box_here.seen_at("POST", "kuvo/box/update").is_empty());
}

#[gpui::test]
fn an_installer_that_breaks_under_a_move_is_said_as_the_move_s(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[&to_move()]);
    bundle.says("move", None, 3, &["not an answer"]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let said = words(&launch, cx);
    assert_eq!((said[0].as_str(), said.last().unwrap().as_str()), ("Your sessions couldn’t be moved.", "Try Again"));
    assert!(!opened(&launch, cx));
}

#[gpui::test]
fn launch_hands_its_release_even_to_an_old_box(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    bundle.says("status", None, 0, &[OURS]);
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

const OURS_SWITCHING: &str = r#"{"verdict":"ours","verb":null,"switching":true,"status":{}}"#;

/// The app open on a Mac whose Kuvo runs, with your other computers.
fn running<'a>(cx: &'a mut TestAppContext, folder: &Path) -> (Bundle, Here, StandIn, Entity<Launch>, &'a mut VisualTestContext) {
    let (bundle, installer) = carried(folder);
    bundle.says("status", None, 0, &[OURS]);
    let here = Here::default();
    let box_here = StandIn::at(Replies::Never, NOW);
    here.answers(&box_here);
    let (launch, cx) = open_again(cx, installer, &here);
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
/// and then a new Kuvo is set up. It's theirs from the start, so it begins with their plans.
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
    cx.simulate_keystrokes("escape");
    run_for(cx, 1.);
    let ways = ["Copy Details", "Start Fresh…", "Try Again"];
    let failed = says("Your sessions couldn’t be moved.", "Kuvo couldn't move your sessions this time.", &ways);
    assert_eq!(words(&launch, cx), failed);
    // Return is Try Again's, not this.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle), ["status", "move", "status", "move"]);
    click(cx, "opening-fresh");
    run_for(cx, 0.5);
    let asks = says("Start fresh on this Mac?", "Kuvo opens empty, without your sessions and bots.\nNothing is deleted.", &["Go Back", "Start Fresh"]);
    assert_eq!(words(&launch, cx), asks);
    cx.simulate_keystrokes("escape");
    run_for(cx, 0.5);
    assert_eq!(words(&launch, cx), failed);
    click(cx, "opening-fresh");
    run_for(cx, 0.5);
    click(cx, "opening-fresh-back");
    run_for(cx, 0.5);
    assert_eq!(words(&launch, cx), failed);
    assert_eq!(verbs(&bundle).len(), 4, "nothing ran on the question alone");
    // It failed as well: said why, and asked again if it's wanted again.
    click(cx, "opening-fresh");
    run_for(cx, 0.5);
    click(cx, "opening-fresh-go");
    run_for(cx, 0.5);
    assert_eq!(words(&launch, cx), says("Kuvo couldn’t start fresh.", "This Mac is full.", &ways));
    here.answers(&StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    click(cx, "opening-fresh");
    run_for(cx, 0.5);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(verbs(&bundle)[4..], ["fresh", "fresh"]);
    assert!(opened(&launch, cx));
    assert_eq!(at(&launch, cx), Some(At::Plans));
}

/// An installer that ends without a word (killed, or the Mac short of memory) can't offer it: the box is
/// asked once that's said. So it is where a Kuvo just moved never answers.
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
    cx.simulate_keystrokes("escape");
    run_for(cx, 1.);
    let said = words(&launch, cx);
    assert_eq!((said[0].as_str(), &said[2..]), ("Your sessions couldn’t be moved.", &["Copy Details", "Start Fresh…", "Try Again"].map(str::to_owned)[..]));
    // Tried again it's done, but doesn't come up. Nothing is offered while it's waited for.
    click(cx, "opening-try-again");
    wait(cx, Duration::from_secs(30));
    assert_eq!(words(&launch, cx), ["Your sessions are moving in.", "This takes a few minutes.", "Starting Kuvo on this Mac"]);
    for _ in 0..4 {
        wait(cx, Duration::from_secs(60));
    }
    assert_eq!(words(&launch, cx), says("Kuvo didn’t start.", STILL_STARTING, &["Copy Details", "Start Fresh…", "Try Again"]));
}

/// A move may need the person (the Mac's password): he says so, in the box's words.
#[gpui::test]
fn a_move_that_waits_for_the_mac_s_password_says_so_until_its_given(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let (bundle, installer) = carried(made.path());
    let at = |waits: &str| format!(r#"{{"verdict":"waits","verb":null,"status":{{"progress":{{"step":"check","title":"Checking nothing is missing","index":4,"of":5{waits}}},{STEPS}}}}}"#);
    bundle.says("status", None, 0, &[&at(r#","waits":"Kuvo is waiting for you.""#)]);
    let here = Here::default();
    let (launch, cx) = open(cx, installer, &here);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(words(&launch, cx), ["Welcome back.", "Kuvo is waiting for you.", "Checking nothing is missing", "4 of 5"]);
    bundle.says("status", None, 0, &[&at("")]);
    wait(cx, Duration::from_secs(2));
    assert_eq!(words(&launch, cx)[1], WELCOME_BACK);
}
