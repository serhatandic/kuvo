//! An installed app (Windows, Linux) whose newer version waits for it to restart: at which moments it does
//! that by itself, that it never does while something would be lost or somebody uses it, and how it comes
//! back. Against the stand-in box; the going itself is noted instead of done (`reopen::Restarts::go`), and
//! time is the test's. Keys and clicks go through the window.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size};
use kuvo::{
    Home,
    reopen::{Reopened, Restarts, Written},
    stand_in::{Replies, StandIn},
    updates::{Updates, stand_in::StandIn as Updater},
};
use kuvo_ui::{Appearance, Theme};

struct Opened<'a> {
    home: Entity<Home>,
    updater: Rc<Updater>,
    tell: async_channel::Sender<()>,
    /// What it noted each time it went.
    went: Rc<RefCell<Vec<Reopened>>>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, reopened: Option<Reopened>) -> Opened<'_> {
    let updater = Rc::new(Updater::installed("0.8.0", None));
    let (tell, changes) = async_channel::unbounded();
    let went = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        Updates::install(updater.clone(), Some(changes), cx);
        let went = went.clone();
        cx.set_global(Restarts { go: Rc::new(move |noted, _| { went.borrow_mut().push(noted.clone()); Ok(()) }), reopened });
    });
    let boxes = kuvo::home::stand_in_boxes(StandIn::new(Replies::Never));
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    home.update_in(cx, |home, window, cx| {
        home.read_at_once(cx);
        window.activate_window();
    });
    cx.run_until_parked();
    Opened { home, updater, tell, went, cx }
}

impl Opened<'_> {
    /// Its computer's Kuvo switched to `version`, and says so.
    fn waits(&mut self, version: Option<&str>) {
        self.updater.facts.borrow_mut().ready = version.map(Into::into);
        self.tell.try_send(()).unwrap();
        self.cx.run_until_parked();
    }

    fn pass(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.cx.executor().advance_clock(Duration::from_secs(1));
            self.cx.run_until_parked();
        }
    }

    fn went(&self) -> usize {
        self.went.borrow().len()
    }

    fn write(&mut self, words: &str) {
        self.home.update_in(self.cx, |home, window, cx| {
            let landing = home.workspace().read(cx).landing().focus_handle(cx);
            window.focus(&landing, cx);
        });
        self.cx.simulate_input(words);
        self.cx.run_until_parked();
    }

    fn written(&mut self) -> String {
        self.home.read_with(self.cx, |home, cx| home.workspace().read(cx).landing().read(cx).field().read(cx).text().to_owned())
    }
}

#[gpui::test]
fn an_app_behind_others_restarts_soon_and_doesnt_come_to_the_front(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.cx.deactivate_window();
    app.pass(120);
    assert_eq!(app.went(), 0, "no version waits");
    app.waits(Some("0.8.1"));
    app.pass(6);
    let went = app.went.borrow().clone();
    assert_eq!(went.len(), 1, "once");
    assert_eq!((went[0].into.as_str(), went[0].front), ("0.8.1", false));
    assert!(went[0].placed.is_some_and(|placed| placed.width == 1200. && placed.height == 800.));
    assert!(went[0].written.is_empty());
}

#[gpui::test]
fn in_front_it_waits_for_a_minute_without_use(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.waits(Some("0.8.1"));
    app.pass(50);
    // A key, a click and a scroll each begin the minute anew.
    app.cx.simulate_keystrokes("shift-f9");
    app.pass(50);
    app.cx.simulate_click(gpui::point(px(900.), px(120.)), Modifiers::default());
    app.pass(50);
    app.cx.simulate_event(gpui::ScrollEvent { position: gpui::point(px(600.), px(400.)), ..Default::default() });
    app.pass(50);
    assert_eq!(app.went(), 0);
    app.pass(20);
    assert_eq!(app.went(), 1);
    assert!(app.went.borrow()[0].front);
}

#[gpui::test]
fn it_never_restarts_over_what_isnt_sent(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.write("half a thought");
    app.cx.deactivate_window();
    app.waits(Some("0.8.1"));
    app.pass(24 * 60);
    assert_eq!(app.went(), 0, "words that aren't sent");
    // Only a file, and no words.
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let landing = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().clone());
    landing.update(app.cx, |landing, cx| {
        landing.field().clone().update(cx, |field, cx| field.set_text("", cx));
        landing.attach([file], cx);
    });
    app.pass(60);
    assert_eq!(app.went(), 0, "a file that isn't sent");
    landing.update(app.cx, |landing, cx| landing.clear_attachments(cx));
    app.pass(6);
    assert_eq!(app.went(), 1, "nothing is left to lose");
}

#[gpui::test]
fn it_never_restarts_while_something_asks(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.cx.deactivate_window();
    // A sheet (the first Quit's note is one).
    assert!(!app.cx.simulate_close());
    app.cx.run_until_parked();
    assert!(app.cx.debug_bounds("quit-note").is_some());
    app.waits(Some("0.8.1"));
    app.pass(600);
    assert_eq!(app.went(), 0, "a sheet is open");
    // The system's file picker: while it's open, the app's window isn't in front.
    let (answer, answers) = async_channel::bounded::<()>(1);
    let picking = app.cx.update(|_, cx| {
        let picked = kuvo::overlay::picking(async move { answers.recv().await });
        cx.spawn(async move |_| drop(picked.await))
    });
    app.cx.simulate_keystrokes("escape");
    app.cx.run_until_parked();
    assert!(app.cx.debug_bounds("quit-note").is_none());
    app.pass(600);
    assert_eq!(app.went(), 0, "a file is being picked");
    answer.try_send(()).unwrap();
    app.pass(6);
    assert_eq!(app.went(), 1);
    drop(picking);
}

#[gpui::test]
fn a_version_that_waits_no_more_isnt_restarted_into(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.waits(Some("0.8.1"));
    app.pass(30);
    app.waits(None);
    app.pass(600);
    assert_eq!(app.went(), 0);
}

#[gpui::test]
fn restart_now_goes_with_what_was_written_and_the_app_comes_back_with_it(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.write("half a thought");
    app.waits(Some("0.8.1"));
    app.cx.update(|_, cx| cx.defer(kuvo::home::restart_now));
    app.cx.run_until_parked();
    let went = app.went.borrow().clone();
    assert_eq!(went.len(), 1, "asked for, it doesn't wait");
    assert_eq!(went[0].written.get(""), Some(&Written { words: "half a thought".into(), files: vec![] }));
}

/// What isn't carried over is said before it's gone; and the app waits for it by itself.
#[gpui::test]
fn words_that_cant_come_back_hold_a_restart_up(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    // (A commit's message, a bot's instructions: any field a person wrote in, also where it's not in focus.)
    let field = app.cx.update(|window, cx| {
        let field = cx.new(|cx| kuvo_ui::TextField::new(cx).placeholder("Message"));
        let search = cx.new(|cx| kuvo_ui::TextField::new(cx).placeholder("Search"));
        for (field, words) in [(&search, "looked for"), (&field, "")] {
            field.update(cx, |field, cx| gpui::EntityInputHandler::replace_text_in_range(field, None, words, window, cx));
        }
        (field, search)
    });
    assert!(!app.cx.update(|_, cx| kuvo_ui::text_field::anything_written(cx)), "a search isn't written");
    app.cx.update(|window, cx| field.0.update(cx, |field, cx| gpui::EntityInputHandler::replace_text_in_range(field, None, "Fix the form", window, cx)));
    app.cx.deactivate_window();
    app.waits(Some("0.8.1"));
    app.pass(600);
    assert_eq!(app.went(), 0);
    let loses = std::rc::Rc::new(std::cell::Cell::new(false));
    let said = loses.clone();
    app.cx.update(|_, cx| cx.defer(move |cx| said.set(kuvo::home::restart_loses(cx))));
    app.cx.run_until_parked();
    assert!(loses.get());
    field.0.update(app.cx, |field, cx| field.set_text("", cx));
    app.pass(6);
    assert_eq!(app.went(), 1);
}

#[gpui::test]
fn an_app_that_came_back_holds_its_words_and_doesnt_try_the_same_version_again(cx: &mut TestAppContext) {
    let mut noted = Reopened::new("0.8.1", true, None);
    noted.written.insert(String::new(), Written { words: "half a thought".into(), files: vec!["/nowhere/gone.png".into()] });
    let mut app = open(cx, Some(noted));
    assert_eq!(app.written(), "half a thought");
    let landing = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().clone());
    assert!(landing.read_with(app.cx, |landing, _| landing.attached().is_empty()), "a file that's gone isn't added");
    landing.update(app.cx, |landing, cx| landing.field().clone().update(cx, |field, cx| field.set_text("", cx)));
    app.cx.deactivate_window();
    app.waits(Some("0.8.1"));
    app.pass(600);
    assert_eq!(app.went(), 0, "it just came back from that one");
    app.waits(Some("0.8.2"));
    app.pass(6);
    assert_eq!(app.went(), 1);
}
