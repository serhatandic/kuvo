//! An installed app (Windows, Linux) whose newer version waits for it to restart: the title bar's button,
//! what's asked first, and the card where a version didn't open. And what's typed, there again after the app
//! went, on every system. Against the stand-in box, with the app's own folder a temporary one; the going itself
//! is noted instead of done (`reopen::Restarts::go`), and time is the test's. Keys and clicks go through the
//! window.

use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

use gpui::{AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size};
use kuvo::{
    Home,
    composer::Composer,
    reopen::{Reopened, Restarts},
    stand_in::{Replies, StandIn},
    updates::{Updates, stand_in::StandIn as Updater},
};
use kuvo_ui::{Appearance, Theme};

struct Opened<'a> {
    home: Entity<Home>,
    /// This computer's Kuvo.
    kuvo: StandIn,
    updater: Rc<Updater>,
    tell: async_channel::Sender<()>,
    /// What it noted each time it went.
    went: Rc<RefCell<Vec<Reopened>>>,
    cx: &'a mut VisualTestContext,
}

/// The app opened, with `folder` its own.
fn open<'a>(cx: &'a mut TestAppContext, folder: &Path) -> Opened<'a> {
    open_after(cx, folder, None)
}

/// The same, after an app from before `kuvo::unsent` noted `restarted`.
fn open_after<'a>(cx: &'a mut TestAppContext, folder: &Path, restarted: Option<Reopened>) -> Opened<'a> {
    let updater = Rc::new(Updater::installed("0.8.0", None));
    let (tell, changes) = async_channel::unbounded();
    let went = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        Updates::install(updater.clone(), Some(changes), cx);
        let went = went.clone();
        cx.set_global(Restarts { go: Rc::new(move |noted, _| { went.borrow_mut().push(noted.clone()); Ok(()) }) });
        kuvo::yours::init(Some(folder.join("settings.json")), cx);
        kuvo::unsent::init(folder.to_owned(), restarted.as_ref().map(|noted| (noted.at(), noted.written.clone())), cx);
    });
    let kuvo = StandIn::new(Replies::Never);
    let boxes = kuvo::home::stand_in_boxes(kuvo.clone());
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
    Opened { home, kuvo, updater, tell, went, cx }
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

    fn click(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
        self.cx.simulate_click(at.center(), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn conversation(&mut self, session: &str) -> Entity<Composer> {
        self.home.update_in(self.cx, |home, window, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.open_session(session, window, cx)));
        self.cx.run_until_parked();
        self.home.read_with(self.cx, |home, cx| home.workspace().read(cx).conversation().expect("the conversation").read(cx).composer().clone())
    }

    fn write_in(&mut self, composer: &Entity<Composer>, words: &str) {
        self.cx.update(|window, cx| {
            let field = composer.focus_handle(cx);
            window.focus(&field, cx);
        });
        self.cx.simulate_input(words);
        self.cx.run_until_parked();
    }

    fn text(&mut self, composer: &Entity<Composer>) -> String {
        composer.read_with(self.cx, |composer, cx| composer.field().read(cx).text().to_owned())
    }

    /// The app is closed (or it crashes: what's written by then is all there is).
    fn goes(mut self) {
        self.pass(1);
        self.cx.update(|window, _| window.remove_window());
        self.cx.run_until_parked();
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
    // (Hours pass here at once: the bots' faces hold still for them.)
    cx.update(|cx| cx.set_reduce_motion(true));
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.waits(Some("0.8.1"));
    app.pass(600);
    app.cx.deactivate_window();
    app.pass(600);
    assert_eq!(app.went(), 0);
}

/// Group chats only a newer app can read: asking again would change nothing, so it's offered to
/// restart once one is ready, and says so in words of its own.
#[gpui::test]
fn what_only_a_newer_app_can_read_offers_the_restart(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.kuvo.live_group_chat();
    app.kuvo.set_group_chats_unreadable();
    app.home.update_in(app.cx, |home, _, cx| home.read_at_once(cx));
    assert!(app.shows("group-chats-error"));
    assert!(!app.shows("group-chats-error-retry") && !app.shows("restart-to-read"));
    app.waits(Some("0.8.1"));
    app.click("restart-to-read");
    assert_eq!(app.went(), 1);
}

/// Restart appears beside the Updates menu only while a version waits.
#[gpui::test]
fn restart_to_update_goes_at_once_and_the_line_is_there_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.write("half a thought");
    assert!(!app.shows("restart-to-update"), "no version waits");
    app.waits(Some("0.8.1"));
    assert!(app.shows("restart-to-update") && app.shows("fleet-chip"));
    assert!(!app.shows("update-chip"), "only one Updates menu");
    app.click("fleet-chip");
    assert!(app.shows("fleet-card"));
    app.click("fleet-chip");
    assert!(!app.shows("fleet-card"));
    app.click("restart-to-update");
    assert!(!app.shows("restart-question"), "nothing would be lost");
    let went = app.went.borrow().clone();
    assert_eq!(went.len(), 1);
    assert!(went[0].front);
    assert!(went[0].placed.is_some_and(|placed| placed.width == 1200. && placed.height == 800.));
    // (Written before it went: nothing waits for the clock.)
    assert!(std::fs::read_to_string(folder.path().join("unsent.json")).unwrap().contains("half a thought"));
    app.waits(None);
    assert!(!app.shows("restart-to-update"));
    app.goes();
    let mut app = open(cx, folder.path());
    assert_eq!(app.written(), "half a thought");
}

/// What isn't kept is said before it's gone, by where it's typed.
#[gpui::test]
fn what_would_be_lost_is_asked_about_first(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.waits(Some("0.8.1"));
    // (Any field a person wrote in, also where it's not in focus. A search isn't written.)
    let (field, _search) = app.cx.update(|window, cx| {
        let field = cx.new(|cx| kuvo_ui::TextField::new(cx).within("New Item").placeholder("Item title"));
        let search = cx.new(|cx| kuvo_ui::TextField::new(cx).placeholder("Search"));
        for (field, words) in [(&search, "looked for"), (&field, "Fix the form")] {
            field.update(cx, |field, cx| gpui::EntityInputHandler::replace_text_in_range(field, None, words, window, cx));
        }
        (field, search)
    });
    assert_eq!(app.cx.update(|_, cx| kuvo_ui::text_field::written_in(cx)), [Some("New Item".into())]);
    app.click("restart-to-update");
    assert!(app.shows("restart-question"));
    app.click("restart-cancel");
    assert!(!app.shows("restart-question"));
    app.click("restart-to-update");
    app.cx.simulate_keystrokes("escape");
    assert!(!app.shows("restart-question"));
    assert_eq!(app.went(), 0);
    app.click("restart-to-update");
    assert!(app.shows("restart-question"));
    app.click("restart-go");
    assert!(!app.shows("restart-question"));
    assert_eq!(app.went(), 1);
    field.update(app.cx, |field, cx| field.set_text("", cx));
    app.click("restart-to-update");
    assert_eq!(app.went(), 2, "nothing would be lost");
}

/// The real form, with the keyboard.
#[gpui::test]
fn a_new_item_thats_typed_is_asked_about_until_its_closed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.waits(Some("0.8.1"));
    app.click("column-queue");
    app.click("queue-new");
    app.cx.simulate_input("Fix the form");
    let lost = |app: &mut Opened<'_>| app.cx.update(|_, cx| kuvo_ui::text_field::written_in(cx));
    assert_eq!(lost(&mut app), [Some("New Item".into())]);
    app.cx.simulate_keystrokes("escape");
    app.cx.run_until_parked();
    assert_eq!(lost(&mut app), []);
}

/// Conversations, a side chat and a group chat, each its own; also where the app just ended.
#[gpui::test]
fn whats_typed_is_there_again_wherever_it_was_typed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.write("for a new one");
    let dark = app.conversation("ses_dark");
    app.write_in(&dark, "in this one");
    // Two pictures' names and a long paste stay what they are.
    let picture = folder.path().join("shot.png");
    std::fs::write(&picture, "").unwrap();
    dark.update(app.cx, |composer, cx| composer.attach([picture.clone()], cx));
    let held = dark.read_with(app.cx, |composer, cx| composer.written(cx));
    let targets = [kuvo::composer::Target::GroupChat { id: "group_chat:group_chat_grp1:keyA".into() }, kuvo::composer::Target::New(kuvo_box::models::StartIn::Side("ses_dark".into()))];
    let client = app.home.read_with(app.cx, |home, _| home.boxes().nearest().unwrap());
    let made = |app: &mut Opened<'_>| targets.clone().map(|target| app.cx.update(|_, cx| cx.new(|cx| Composer::new(client.clone(), target, false, cx))));
    for (composer, words) in made(&mut app).iter().zip(["to the group", "on the side"]) {
        composer.update(app.cx, |composer, cx| composer.field().clone().update(cx, |field, cx| field.set_text(words, cx)));
    }
    app.goes();

    let mut app = open(cx, folder.path());
    assert_eq!(app.written(), "for a new one");
    let dark = app.conversation("ses_dark");
    assert_eq!(dark.read_with(app.cx, |composer, cx| composer.written(cx)), held);
    let again = made(&mut app);
    assert_eq!(again.each_ref().map(|composer| app.text(composer)), ["to the group", "on the side"]);
    // An unavailable file stays attached until explicitly removed.
    std::fs::remove_file(&picture).unwrap();
    again[0].update(app.cx, |composer, cx| composer.field().clone().update(cx, |field, cx| field.set_text("", cx)));
    drop(again);
    app.goes();
    let mut app = open(cx, folder.path());
    let [group, side] = made(&mut app);
    assert_eq!((app.text(&group), app.text(&side)), (String::new(), "on the side".into()));
    let dark = app.conversation("ses_dark");
    assert_eq!(dark.read_with(app.cx, |composer, _| composer.attached().to_vec()), [picture]);
    assert_eq!(app.text(&dark), "in this one");
    dark.update(app.cx, |composer, cx| composer.detach(0, cx));
    app.goes();
    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    assert!(dark.read_with(app.cx, |composer, _| composer.attached().is_empty()));
    assert_eq!(app.text(&dark), "in this one");
}

#[gpui::test]
fn reopened_attachments_wait_for_an_explicit_send_after_a_drive_returns(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let drive = folder.path().join("drive");
    let away = folder.path().join("disconnected");
    std::fs::create_dir(&drive).unwrap();
    let paths = [folder.path().join("a.txt"), drive.join("b.txt"), folder.path().join("c.txt")];
    for path in &paths {
        std::fs::write(path, "sample").unwrap();
    }
    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    app.write_in(&dark, "Compare");
    dark.update(app.cx, |composer, cx| composer.attach_named(paths.clone(), cx));
    app.cx.run_until_parked();
    let original = dark.read_with(app.cx, |composer, cx| composer.written(cx));
    assert_eq!(original.files, paths);
    assert_eq!(original.words, "Compare [a.txt] [b.txt] [c.txt] ");
    app.goes();

    std::fs::rename(&drive, &away).unwrap();
    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    assert_eq!(dark.read_with(app.cx, |composer, cx| composer.written(cx)), original);
    dark.update(app.cx, |composer, cx| composer.send(cx));
    app.cx.run_until_parked();
    let failed = dark.read_with(app.cx, |composer, _| composer.outgoing().to_vec());
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].failed.as_deref(), Some("“b.txt” couldn’t be read."));
    assert_eq!(failed[0].files, paths);
    assert!(app.kuvo.seen_at("POST", "kuvo/sessions/ses_dark/send").is_empty());
    std::fs::rename(&away, &drive).unwrap();
    app.pass(2);
    assert!(app.kuvo.seen_at("POST", "kuvo/sessions/ses_dark/send").is_empty());
    dark.update(app.cx, |composer, cx| composer.edit_unsent(&failed[0].id, cx));
    app.cx.run_until_parked();
    assert_eq!(dark.read_with(app.cx, |composer, cx| composer.written(cx)), original);
    dark.update(app.cx, |composer, cx| composer.send(cx));
    app.cx.run_until_parked();
    let sent = app.kuvo.seen_at("POST", "kuvo/sessions/ses_dark/send");
    assert_eq!(sent.len(), 1);
    let body = sent[0].body.as_ref().unwrap();
    assert_eq!(body["words"], original.words);
    let files = body["files"].as_array().unwrap();
    assert_eq!(files.iter().map(|file| file["name"].as_str().unwrap()).collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt"]);
    assert!(files.iter().all(|file| file["uri"].as_str().unwrap().starts_with("file://")));
}

#[gpui::test]
fn a_pasted_picture_stays_as_long_as_its_draft_and_a_missing_one_keeps_its_place(cx: &mut TestAppContext) {
    use gpui::{Image, ImageFormat};
    use std::time::SystemTime;
    let folder = tempfile::tempdir().unwrap();
    let pasted = folder.path().join("Pasted");
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(2, 2).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let image = Image::from_bytes(ImageFormat::Png, bytes.into_inner());
    let now = SystemTime::now();
    let path = kuvo::pasted::save(&image, &pasted, now).unwrap();
    let copied = kuvo::pasted::keep_bytes(b"notes", "notes.txt", &pasted, now).unwrap();
    let other = kuvo::pasted::save(&image, &pasted, now).unwrap();
    let mut app = open(cx, folder.path());
    app.cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.clone())));
    app.write("Explain");
    let landing = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().clone());
    landing.update(app.cx, |composer, cx| composer.attach_named([path.clone(), copied.clone()], cx));
    app.cx.run_until_parked();
    let original = landing.read_with(app.cx, |composer, cx| composer.written(cx));
    app.goes();

    // The next paste lets go of what's a week old, but not of what's still to be sent.
    kuvo::pasted::save(&image, &pasted, now + Duration::from_secs(8 * 24 * 3600)).unwrap();
    assert!(path.exists() && copied.exists());
    assert!(!other.exists());

    std::fs::remove_file(&path).unwrap();
    let app = open(cx, folder.path());
    let landing = app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().clone());
    assert_eq!(landing.read_with(app.cx, |composer, cx| composer.written(cx)), original);
    landing.update(app.cx, |composer, cx| composer.send(cx));
    app.cx.run_until_parked();
    let why = landing.read_with(app.cx, |composer, cx| composer.field().read(cx).error().map(|why| why.to_string()));
    assert_eq!(why, Some(format!("“{}” couldn’t be read.", path.file_name().unwrap().to_string_lossy())));
    assert_eq!(landing.read_with(app.cx, |composer, cx| composer.written(cx)), original);
    landing.update(app.cx, |composer, cx| {
        composer.detach(1, cx);
        composer.detach(0, cx);
    });
    app.goes();
    let mut app = open(cx, folder.path());
    assert_eq!(app.written().trim(), "Explain");
    assert!(app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().read(cx).attached().is_empty()));
}

/// Sent while its computer's Kuvo doesn't answer, as it may around an update: those words are nowhere else.
#[gpui::test]
fn a_message_its_computer_doesnt_have_yet_is_there_again(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    app.kuvo.set_down(true);
    app.write_in(&dark, "sent meanwhile");
    app.cx.simulate_keystrokes("enter");
    app.write_in(&dark, "and half a thought");
    assert_eq!(app.text(&dark), "and half a thought");
    let words = |app: &mut Opened<'_>, composer: &Entity<Composer>| composer.read_with(app.cx, |composer, cx| composer.written(cx).words);
    assert_eq!(words(&mut app, &dark), "sent meanwhile\n\nand half a thought");
    app.waits(Some("0.8.1"));
    app.click("restart-to-update");
    assert_eq!(app.went(), 1);
    app.goes();

    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    assert_eq!(app.text(&dark), "sent meanwhile\n\nand half a thought");
    // One its computer takes is gone from here.
    app.cx.simulate_keystrokes("enter");
    app.cx.run_until_parked();
    assert_eq!(words(&mut app, &dark), "");
    app.goes();
    let mut app = open(cx, folder.path());
    let dark = app.conversation("ses_dark");
    assert_eq!(app.text(&dark), "");
}

/// The app before this one noted what was typed where it restarts: this one takes it, the once.
#[gpui::test]
fn an_older_apps_words_come_along(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut noted = serde_json::to_value(Reopened::new(true, None)).unwrap();
    noted["written"] = serde_json::json!({ "": { "words": "half a thought", "files": [folder.path().join("gone.png")] }, "ses_dark": { "words": "in this one" } });
    let noted: Reopened = serde_json::from_value(noted).unwrap();
    let mut app = open_after(cx, folder.path(), Some(noted.clone()));
    assert_eq!(app.written(), "half a thought");
    assert_eq!(app.home.read_with(app.cx, |home, cx| home.workspace().read(cx).landing().read(cx).attached().to_vec()), [folder.path().join("gone.png")]);
    let dark = app.conversation("ses_dark");
    assert_eq!(app.text(&dark), "in this one");
    app.write_in(&dark, ", and more");
    app.goes();
    // It's opened again before what that app noted is gone.
    let mut app = open_after(cx, folder.path(), Some(noted));
    let dark = app.conversation("ses_dark");
    assert_eq!(app.text(&dark), "in this one, and more");
}

/// Once, until it's closed, also after the app is opened again; the next version that doesn't open says so too.
#[gpui::test]
fn going_back_is_said_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    let back = |app: &mut Opened<'_>, version: &str| {
        app.updater.facts.borrow_mut().back = Some((version.into(), format!("Kuvo {version} didn’t open, so you’re back on 0.8.0.")));
        app.tell.try_send(()).unwrap();
        app.shows("went-back")
    };
    assert!(!app.shows("went-back"));
    assert!(back(&mut app, "0.8.1"));
    app.goes();
    let mut app = open(cx, folder.path());
    assert!(back(&mut app, "0.8.1"), "it wasn't closed");
    app.click("went-back-close");
    assert!(!app.shows("went-back"));
    app.goes();
    let mut app = open(cx, folder.path());
    assert!(!back(&mut app, "0.8.1"));
    assert!(back(&mut app, "0.8.2"));
}

/// It came back as it was: what kept the update is said until it's closed, and Restart is still there.
#[gpui::test]
fn what_kept_the_update_is_said_as_the_app_comes_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.updater.facts.borrow_mut().held = Some("Another copy of Kuvo was still open, so the update couldn’t go in.".into());
    app.waits(Some("0.8.1"));
    assert!(app.shows("update-held") && app.shows("restart-to-update"));
    app.click("update-held-close");
    assert!(!app.shows("update-held") && app.shows("restart-to-update"));
    // Something else was in the way the next time.
    app.updater.facts.borrow_mut().held = Some("This Mac’s disk is full, so the update couldn’t go in.".into());
    app.waits(Some("0.8.1"));
    assert!(app.shows("update-held"));
    app.waits(None);
    assert!(!app.shows("update-held"), "nothing waits any more");
}

/// Where it can't even begin to restart, the app stays open and says why, each time.
#[gpui::test]
fn an_app_that_cant_begin_to_restart_stays_and_says_why(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.cx.update(|_, cx| cx.set_global(Restarts { go: Rc::new(|_, _| Err("The disk is full, so Kuvo can’t restart to update.".into())) }));
    app.waits(Some("0.8.1"));
    for _ in 0..2 {
        app.click("restart-to-update");
        app.cx.run_until_parked();
        assert!(app.shows("update-held") && app.shows("restart-to-update"));
        app.click("update-held-close");
        assert!(!app.shows("update-held"));
    }
}

/// It's away from what a person works with: the composer, the title bar's buttons, and the side panel, beside the
/// conversation in a wide window and over it in a narrow one.
#[gpui::test]
fn the_card_of_going_back_covers_nothing_thats_worked_with(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.conversation("ses_dark");
    app.updater.facts.borrow_mut().back = Some(("0.8.1".into(), "Kuvo 0.8.1 didn’t open, so you’re back on 0.8.0.".into()));
    app.tell.try_send(()).unwrap();
    for (wide, panel) in [(1280., false), (1280., true), (1600., true), (860., false)] {
        app.cx.simulate_resize(gpui::size(gpui::px(wide), gpui::px(820.)));
        app.home.update(app.cx, |home, cx| home.workspace().clone().update(cx, |workspace, cx| if workspace.is_panel_open() != panel { workspace.toggle_panel(cx) }));
        app.cx.run_until_parked();
        let at = |app: &mut Opened<'_>, selector| app.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't on screen at {wide}"));
        let card = at(&mut app, "went-back");
        assert!(card.top() >= gpui::px(kuvo::title_bar::HEIGHT), "under the title bar at {wide}: {card:?}");
        assert!(card.bottom() <= at(&mut app, "composer-card").top(), "above the composer at {wide}: {card:?}");
        let view = at(&mut app, "workspace-content");
        assert!(card.left() >= view.left() && card.right() <= view.right(), "in the main view at {wide}: {card:?} in {view:?}");
        if panel {
            assert!(card.right() <= at(&mut app, "panel-strip").left(), "beside the panel at {wide}: {card:?}");
        }
        assert!(app.cx.debug_bounds("went-back-close").is_some());
    }
    // Over the conversation, the panel is over the card too: what's pressed there is the panel's.
    app.cx.simulate_resize(gpui::size(gpui::px(740.), gpui::px(820.)));
    app.home.update(app.cx, |home, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_panel(cx)));
    app.cx.run_until_parked();
    assert!(app.shows("panel-sheet"));
    app.click("went-back-close");
    assert!(app.shows("went-back"), "the panel covers it");
    app.home.update(app.cx, |home, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.toggle_panel(cx)));
    app.cx.run_until_parked();
    // Over a group chat's composer too; a page without a composer has its buttons at its top.
    app.cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    app.home.update_in(app.cx, |home, window, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.open_group("grp_launch", window, cx)));
    app.cx.run_until_parked();
    let at = |app: &mut Opened<'_>, selector| app.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    let card = at(&mut app, "went-back");
    assert!(card.bottom() <= at(&mut app, "composer-card").top(), "{card:?}");
    app.home.update_in(app.cx, |home, window, cx| home.workspace().clone().update(cx, |workspace, cx| workspace.show_area(kuvo::area::Area::Queue, window, cx)));
    app.cx.run_until_parked();
    let (card, view) = (at(&mut app, "went-back"), at(&mut app, "workspace-content"));
    assert!(card.top() > view.center().y && card.bottom() < view.bottom(), "{card:?} in {view:?}");
    app.click("went-back-close");
    assert!(!app.shows("went-back"));
}

/// What was being written to a group chat in 0.7.2 is in its message box after the update.
#[gpui::test]
fn what_was_being_written_to_an_earlier_group_chat_is_still_there(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    let words = kuvo::unsent::Written { words: "Friday works for me".into(), ..Default::default() };
    let before = app.cx.update(|_, cx| cx.new(|_| ()));
    app.cx.update(|_, cx| kuvo::unsent::keep("group:grp_7k2m", before.entity_id(), words, cx));
    app.goes();
    let mut app = open(cx, folder.path());
    let client = app.home.read_with(app.cx, |home, _| home.boxes().nearest().unwrap());
    let target = kuvo::composer::Target::GroupChat { id: "group_chat:group_chat_grp7k2m:keyA".into() };
    let composer = app.cx.update(|_, cx| cx.new(|cx| Composer::new(client, target, false, cx)));
    assert_eq!(app.text(&composer), "Friday works for me");
}

/// After going back, the version before opens with what the newer one saved: what it doesn't know in its own
/// files is passed over, and what it knows is there.
#[gpui::test]
fn after_going_back_the_older_app_opens_with_what_the_newer_one_saved(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = open(cx, folder.path());
    app.write("still here");
    app.goes();
    // The newer version wrote both files, with what this one doesn't know beside what it does.
    for name in ["settings.json", "unsent.json"] {
        let file = folder.path().join(name);
        let mut saved: serde_json::Value = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_else(|| serde_json::json!({}));
        if let Some(saved) = saved.as_object_mut() {
            saved.insert("fromANewerVersion".into(), serde_json::json!({ "kept": [1, 2, 3] }));
            for (_, inner) in saved.iter_mut() {
                if let Some(inner) = inner.as_object_mut() {
                    inner.insert("newerField".into(), serde_json::json!(true));
                }
            }
        }
        std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    }
    let mut app = open(cx, folder.path());
    assert_eq!(app.written(), "still here");
}
