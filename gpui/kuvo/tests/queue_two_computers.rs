//! The Work Queue in the app on A as its computers start and go away: two real boxes joined as a
//! real setup joins (`kuvo_box/tests/two_computers/harness.rs`), an item written on B. At every
//! moment the window shows the list as the boxes say it, or that it's loading, said once, in the
//! page: never none or an empty list. A real failure (A's saved queue unreadable) says so, with the
//! box's reason and Try Again, and Try Again lists it once it can be read.
//!
//! Needs the box built (`scripts/cargo-box.sh build -p kuvo-box`) and `node` on the PATH.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::area::Area;
use kuvo::areas::Reading;
use kuvo::workspace::Workspace;
use kuvo_box::work_queue::NewItem;
use kuvo_ui::{Appearance, Theme};

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

/// What the window shows of the Work Queue now.
#[derive(Debug, PartialEq)]
enum Seen {
    Listed,
    Loading,
    /// Couldn't be read, in the box's words.
    Failed(String),
    Other,
}

/// What's shown; it panics on anything drawn as known that isn't (none, an empty list, a loading
/// line said twice or asking to try again).
fn seen(cx: &mut VisualTestContext, workspace: &Entity<Workspace>, item: &str) -> Seen {
    for wrong in ["queue-empty", "queue-chip-open-count-0", "queue-starting"] {
        assert!(!shown(cx, wrong), "{wrong} drawn");
    }
    if shown(cx, "queue-failed") {
        assert!(shown(cx, "queue-failed-retry"), "a failure offers Try Again");
        let why = workspace.read_with(cx, |workspace, cx| {
            let page = workspace.area_view(Area::Queue).and_then(|view| view.read(cx).queue_page().cloned()).expect("the Work Queue");
            match page.read(cx).said() {
                Reading::Failed(why) => why.clone(),
                _ => String::new(),
            }
        });
        return Seen::Failed(why);
    }
    if let Some(line) = cx.debug_bounds("queue-loading") {
        let sidebar = cx.debug_bounds("area-sidebar").expect("the sidebar");
        assert!(line.left() >= sidebar.right(), "the loading line is the page's, said once");
        return Seen::Loading;
    }
    if shown(cx, &format!("item-{item}")) { Seen::Listed } else { Seen::Other }
}

/// Lets the window, its timers and the boxes go on for `within`, or until `done`, checking what's
/// drawn each moment; what it saw, in order, each once in a row.
fn watch(cx: &mut VisualTestContext, workspace: &Entity<Workspace>, item: &str, within: Duration, mut done: impl FnMut(&Seen) -> bool) -> Vec<Seen> {
    let deadline = Instant::now() + within;
    let mut saw: Vec<Seen> = Vec::new();
    loop {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        let now = seen(cx, workspace, item);
        let finished = done(&now);
        if saw.last() != Some(&now) {
            saw.push(now);
        }
        if finished || Instant::now() >= deadline {
            return saw;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn failed(saw: &[Seen]) -> bool {
    saw.iter().any(|each| matches!(each, Seen::Failed(_)))
}

fn app_on_a<'a>(cx: &'a mut TestAppContext, two: &TwoComputers) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = two.app();
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    // (Nobody has had the first minutes on these fresh boxes: the app as it is once they're over.)
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.drop_opening(cx);
        workspace.show_area(Area::Queue, window, cx);
    });
    (workspace, cx)
}

#[gpui::test]
fn the_work_queue_on_a_is_loading_once_or_listed_as_its_computers_start_and_go(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let item = two.on_b().add_work_item(&NewItem { title: "Check the build on B".into(), ..NewItem::default() }).expect("written on B").id;

    // A real failure: A's saved Work Queue can't be read as the app opens.
    let saved = two.a.home.join("run/work-queue/queue.db");
    let set_aside = |away: bool| for end in ["", "-wal", "-shm"] {
        let [here, aside] = [format!("{}{end}", saved.display()), format!("{}.kept{end}", saved.display())];
        let (from, to) = if away { (here, aside) } else { (aside, here) };
        let _ = std::fs::remove_file(&to);
        let _ = std::fs::rename(from, to);
    };
    two.stop_box("A");
    set_aside(true);
    std::fs::write(&saved, b"This is no Work Queue.".repeat(100)).unwrap();
    two.start_box("A");
    let (workspace, cx) = app_on_a(cx, &two);
    let broken = watch(cx, &workspace, &item, Duration::from_secs(120), |now| matches!(now, Seen::Failed(_)));
    eprintln!("A's saved queue unreadable: {broken:?}");
    let Some(Seen::Failed(why)) = broken.last() else { panic!("the failure is said: {broken:?}") };
    assert!(why.contains("can't be read") || why.contains("can’t be read"), "in the box's words: {why}");
    // Mended, Try Again lists it.
    two.stop_box("A");
    set_aside(false);
    two.start_box("A");
    let retry = cx.debug_bounds("queue-failed-retry").expect("Try Again");
    cx.simulate_click(retry.center(), Modifiers::default());
    let mended = watch(cx, &workspace, &item, Duration::from_secs(120), |now| *now == Seen::Listed);
    eprintln!("mended, Try Again: {mended:?}");
    assert_eq!(mended.last(), Some(&Seen::Listed), "listed after Try Again");

    // A's own box switched off, then started again (the window watched throughout): what was
    // listed, or loading, until it's listed again by itself; never failed.
    two.stop_box("A");
    let away = watch(cx, &workspace, &item, Duration::from_secs(5), |_| false);
    eprintln!("A switched off: {away:?}");
    let restarted = std::thread::scope(|scope| {
        let starting = scope.spawn(|| two.start_box("A"));
        let mut saw = watch(cx, &workspace, &item, Duration::from_secs(120), |_| starting.is_finished());
        starting.join().expect("A started again");
        saw.extend(watch(cx, &workspace, &item, Duration::from_secs(120), |now| *now == Seen::Listed));
        saw
    });
    eprintln!("A starting again: {restarted:?}");
    assert!(!failed(&away) && !failed(&restarted));
    assert_eq!(restarted.last(), Some(&Seen::Listed), "listed again by itself once A answers");

    // B switched off: nothing on A says none or fails; started again, it's listed.
    two.stop_box("B");
    let b_away = watch(cx, &workspace, &item, Duration::from_secs(10), |_| false);
    eprintln!("B switched off: {b_away:?}");
    two.start_box("B");
    let back = watch(cx, &workspace, &item, Duration::from_secs(120), |now| *now == Seen::Listed);
    eprintln!("B back: {back:?}");
    assert!(!failed(&b_away) && !failed(&back));
    assert_eq!(back.last(), Some(&Seen::Listed));
}
