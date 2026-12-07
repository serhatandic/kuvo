//! An installed app (Windows, Linux) whose newer version waits for it to restart: that it does only when
//! asked, what would be lost then, and how it comes back. Against the stand-in box; the going itself is noted instead of done (`reopen::Restarts::go`), and
//! time is the test's. Keys and clicks go through the window.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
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

    fn restarts(&mut self) {
        self.cx.update(|_, cx| cx.defer(kuvo::home::restart_now));
        self.cx.run_until_parked();
    }

    /// Whether something written would be gone with a restart now.
    fn loses(&mut self) -> bool {
        let loses = Rc::new(std::cell::Cell::new(false));
        let said = loses.clone();
        self.cx.update(|_, cx| cx.defer(move |cx| said.set(kuvo::home::restart_loses(cx))));
        self.cx.run_until_parked();
        loses.get()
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
fn it_never_restarts_by_itself(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.waits(Some("0.8.1"));
    app.pass(600);
    app.cx.deactivate_window();
    app.pass(600);
    assert_eq!(app.went(), 0);
}

#[gpui::test]
fn restart_now_goes_with_what_was_written_and_the_app_comes_back_with_it(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    app.write("half a thought");
    app.restarts();
    assert_eq!(app.went(), 0, "no version waits");
    app.waits(Some("0.8.1"));
    assert!(!app.loses(), "it comes back with that");
    app.restarts();
    let went = app.went.borrow().clone();
    assert_eq!(went.len(), 1);
    assert!(went[0].front);
    assert!(went[0].placed.is_some_and(|placed| placed.width == 1200. && placed.height == 800.));
    assert_eq!(went[0].written.get(""), Some(&Written { words: "half a thought".into(), files: vec![] }));
}

/// What isn't carried over is said before it's gone.
#[gpui::test]
fn words_that_cant_come_back_are_known(cx: &mut TestAppContext) {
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
    assert!(app.loses());
    field.0.update(app.cx, |field, cx| field.set_text("", cx));
    assert!(!app.loses());
}

#[gpui::test]
fn an_app_that_came_back_holds_its_words(cx: &mut TestAppContext) {
    let mut noted = Reopened::new(true, None);
    noted.written.insert(String::new(), Written { words: "half a thought".into(), files: vec!["/nowhere/gone.png".into()] });
    let mut app = open(cx, Some(noted));
    assert_eq!(app.written(), "half a thought");
    let landing = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().clone());
    assert!(landing.read_with(app.cx, |landing, _| landing.attached().is_empty()), "a file that's gone isn't added");
}

/// With the keyboard alone, as somebody writes in a conversation and goes to Settings to restart.
#[gpui::test]
fn a_line_in_a_conversation_is_there_again_in_the_same_one(cx: &mut TestAppContext) {
    const SESSION: &str = "ses_dark";
    fn shows(app: &mut Opened<'_>) {
        app.home.update_in(app.cx, |home, window, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.open_session(SESSION, window, cx)));
        app.cx.run_until_parked();
    }
    let mut app = open(cx, None);
    shows(&mut app);
    app.cx.simulate_keystrokes("ctrl-5 ctrl-2");
    app.cx.simulate_input("half a thought");
    app.cx.simulate_keystrokes("ctrl-5");
    app.waits(Some("0.8.1"));
    assert!(!app.loses());
    app.restarts();
    let noted = app.went.borrow()[0].clone();
    assert_eq!(noted.written.keys().collect::<Vec<_>>(), [SESSION]);
    let mut app = open(cx, Some(noted.clone()));
    shows(&mut app);
    let again = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).written(cx));
    assert_eq!(again, noted.written);
}
