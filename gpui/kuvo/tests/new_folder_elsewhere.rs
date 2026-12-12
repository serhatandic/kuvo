//! New Folder… in Create Project's and the first run's folder choosers, on another of your
//! computers: two real boxes joined as a real setup joins
//! (`kuvo_box/tests/two_computers/harness.rs`), the app's window on A, the folders made on B's disk
//! by B's own box, reached over the relay as the app reaches it.
//!
//! Needs `node` and the box built (`scripts/cargo-box.sh build -p kuvo-box`), as `two_computers`.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::first_run::Step;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};

const WITHIN: Duration = Duration::from_secs(60);

/// Lets the window, the clock and the link's threads go on until `check` holds.
fn until(cx: &mut VisualTestContext, what: &str, check: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + WITHIN;
    loop {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "waited {WITHIN:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    until(cx, selector, |cx| bounds(cx, selector).is_some());
    let at = bounds(cx, selector).unwrap();
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn window(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    (workspace, cx)
}

/// A folder `Work` in each computer's home folder, B's with a `taken` folder that has a file in it:
/// where each is on this disk.
fn work_on_each(two: &TwoComputers) -> (PathBuf, PathBuf) {
    let work = |client: BoxClient| PathBuf::from(client.folders_in("~").expect("its home folder").path).join("Work");
    let (a, b) = (work(two.app()), work(two.on_b()));
    assert_ne!(a, b);
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(b.join("taken")).unwrap();
    std::fs::write(b.join("taken/notes.txt"), "kept").unwrap();
    (a, b)
}

/// A name that's there is refused in place and left as it was; another is made, and opened.
fn refused_then_made(cx: &mut VisualTestContext, new: &str, row: &str, b: &Path) {
    click(cx, new);
    until(cx, "the name's field", |cx| bounds(cx, &format!("{row}-name")).is_some());
    cx.simulate_input("taken");
    cx.simulate_keystrokes("enter");
    until(cx, "why it's refused", |cx| bounds(cx, &format!("{row}-problem")).is_some());
    assert_eq!(std::fs::read_to_string(b.join("taken/notes.txt")).unwrap(), "kept");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("garden");
    cx.simulate_keystrokes("enter");
    until(cx, "the new folder open", |cx| bounds(cx, row).is_none());
    assert!(b.join("garden").is_dir(), "made on B");
}

#[gpui::test]
fn create_project_on_b_makes_a_new_folder_there_and_the_project_in_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (a, b) = work_on_each(&two);
    two.app().set_welcomed(true).expect("A's first run had");
    let name = two.app().computers().expect("your computers").into_iter().find(|computer| computer.key == two.b.key).expect("B among them").name;
    let (workspace, cx) = window(cx, two.app());
    until(cx, "B to run on", |cx| workspace.read_with(cx, |workspace, _| workspace.runs_on().iter().any(|row| row.computer.id == two.b.key && !row.away)));
    click(cx, "add-project");
    click(cx, "create-project-computer");
    click(cx, &format!("menu-item-{name}"));
    click(cx, "create-project-add");
    click(cx, "create-project-browse-Work");
    until(cx, "B's Work", |cx| bounds(cx, "create-project-browse-taken").is_some());

    refused_then_made(cx, "create-project-folder-new", "create-project-new-folder", &b);
    assert!(!a.join("garden").exists(), "nothing made on A");

    until(cx, "B's new folder read", |cx| bounds(cx, "create-project-browse-list-empty").is_some());
    click(cx, "create-project-browse-add");
    let sheet = workspace.read_with(cx, |workspace, _| workspace.create_project().cloned()).expect("the sheet");
    let garden = std::fs::canonicalize(b.join("garden")).unwrap();
    let added = sheet.read_with(cx, |sheet, _| sheet.folders().to_vec());
    assert_eq!(added.iter().map(|path| std::fs::canonicalize(path).unwrap()).collect::<Vec<_>>(), [garden]);
    click(cx, "create-project-create");
    until(cx, "the project made", |cx| bounds(cx, "create-project").is_none());
}

#[gpui::test]
fn the_first_run_on_b_makes_a_new_folder_there_and_starts_in_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (a, b) = work_on_each(&two);
    // (The window is B's where this computer has no box of its own.)
    let (workspace, cx) = window(cx, two.b_from_a());
    until(cx, "the first run", |cx| workspace.read_with(cx, |workspace, _| workspace.first_run().is_some()));
    let run = workspace.read_with(cx, |workspace, _| workspace.first_run().cloned()).unwrap();
    until(cx, "where to work", |cx| {
        run.update(cx, |run, cx| match run.step() {
            Step::Where => {}
            Step::Allow if !run.can_go_on(cx) => run.not_now(cx),
            _ => run.go_on(cx),
        });
        run.read_with(cx, |run, _| run.step()) == Step::Where
    });
    click(cx, "first-run-choose");
    click(cx, "first-run-browse-Work");
    until(cx, "B's Work", |cx| bounds(cx, "first-run-browse-taken").is_some());

    refused_then_made(cx, "first-run-folder-new", "first-run-new-folder", &b);
    assert!(!a.join("garden").exists(), "nothing made on A");

    until(cx, "B's new folder read", |cx| bounds(cx, "first-run-browse-empty").is_some());
    click(cx, "first-run-next");
    assert_eq!(run.read_with(cx, |run, _| run.step()), Step::Where);
    let Some(StartIn::Project(place)) = run.read_with(cx, |run, _| run.place().cloned()) else { panic!("no folder picked") };
    assert_eq!(std::fs::canonicalize(place).unwrap(), std::fs::canonicalize(b.join("garden")).unwrap());
}
