//! The model picker of a bot on another of your computers, in the app on A (#5309): two real boxes
//! joined as a real setup joins (`kuvo_box/tests/two_computers/harness.rs`), the bot and its
//! conversation on B, the app on A opening its conversation and its picker as you would, as soon
//! as its model chip shows. The picker lists B's models once the conversation knows where it runs
//! on B, without being opened again; with B switched off, it says so, never "Finding…" for good.
//! (The order is the user's: the model chip read from B before the conversation's first answer,
//! which takes a few trips more.)
//! Also covers a bot opened before its connection is made: the model, Files tab and files
//! shown in the conversation and side panel must be read on the owner after the connection arrives.
//!
//! Needs the box built (`scripts/cargo-box.sh build -p kuvo-box`) and `node` on the PATH.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::area::Area;
use kuvo::areas::Reading;
use kuvo::composer::Composer;
use kuvo::workspace::Workspace;
use kuvo_ui::{Appearance, Theme};
use kuvo_box::{BoxClient, Result, transport::{Closer, Request, Response, Stream, Transport}};
use serde_json::json;

const BOT: &str = "bot_contentbot1";
const SESSION: &str = "ses_contentbot1";

/// A bot that lives on B, its conversation where B keeps conversations.
fn a_bot_on_b(two: &TwoComputers) {
    let folder = two.b.home.join("bots").join(BOT);
    std::fs::create_dir_all(&folder).unwrap();
    let at = "2026-11-28T09:00:00Z";
    let look = json!({ "color": "lilac", "shape": "round", "face": "calm" });
    std::fs::write(folder.join("bot.json"), json!({ "kuvo": 1, "id": BOT, "name": "Content Bot", "job": "Sharpens X drafts", "look": look, "created": at, "updated": at }).to_string()).unwrap();
    std::fs::write(folder.join("session"), SESSION).unwrap();
    std::fs::write(folder.join("MEMORY.md"), "# Content Bot's memory\n").unwrap();
    std::fs::write(folder.join("via"), "bridge").unwrap();
    two.agents("B", "agents.seed", json!([SESSION, { "title": "Content Bot", "directory": folder, "metadata": { "kuvo": { "bot": BOT } } }]));
}

/// Lets the window and the link's threads go on until `check` gives something, failing after
/// `within` with what it waited for.
fn until<T>(cx: &mut VisualTestContext, what: &str, within: Duration, mut check: impl FnMut(&mut VisualTestContext) -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        cx.run_until_parked();
        if let Some(found) = check(cx) {
            return found;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The app on A, its Bots open, once it lists B's bot.
fn app_on_a<'a>(cx: &'a mut TestAppContext, two: &TwoComputers) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    app_on_a_with(cx, two, two.app())
}

fn app_on_a_with<'a>(cx: &'a mut TestAppContext, two: &TwoComputers, client: BoxClient) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    // First run fills the window. A bot opened behind it has no visible panel or composer.
    two.app().set_welcomed(true).expect("A has finished setup");
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    until(cx, "A's workspace", LISTED_WITHIN, |cx| {
        workspace.read_with(cx, |workspace, _| workspace.sidebar_available().then_some(()))
    });
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    let bots = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).expect("Bots");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        cx.run_until_parked();
        let listed = bots.read_with(cx, |bots, _| match bots.bots() {
            Reading::Ready(said) => Ok(said.elsewhere.iter().any(|bot| bot.id == BOT && !bot.session.is_empty())),
            other => Err(format!("{:?}", matches!(other, Reading::NotYet))),
        });
        if listed == Ok(true) {
            break;
        }
        assert!(Instant::now() < deadline, "A never listed B's bot: {listed:?}; A's box says {:?}", two.app().bots_said().map(|said| said.elsewhere.into_iter().map(|bot| (bot.id, bot.session)).collect::<Vec<_>>()));
        std::thread::sleep(Duration::from_millis(10));
    }
    (workspace, cx)
}

/// The bot's conversation opened on A, as clicking it does; its composer.
fn open_the_bot(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Composer> {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat(BOT, SESSION, None, window, cx));
    workspace.read_with(cx, |workspace, cx| workspace.bot_chat().expect("its conversation").1.read(cx).composer().clone())
}

/// The bot's conversation opened on A and its picker opened at once, before the conversation's
/// first answer is taken: its model chip read from B right away, as it shows first whenever finding
/// where the conversation runs takes longer than reading its model (on the relay a few trips more,
/// and longer still for a long conversation).
fn open_the_bot_and_its_picker_at_once(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Composer> {
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_bot_chat(BOT, SESSION, None, window, cx);
        let composer = workspace.bot_chat().expect("its conversation").1.read(cx).composer().clone();
        composer.update(cx, |composer, cx| {
            composer.read_at_once(cx);
            assert!(composer.chip_label().is_some(), "its model, read from B");
            assert!(!composer.can_pick(), "where it runs isn't known yet");
            assert!(composer.open_model_picker(window, cx).is_some(), "the picker opens");
        });
        composer
    })
}

fn listed(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> Vec<String> {
    composer.read_with(cx, |composer, cx| composer.open_picker_models(cx))
}

fn notice(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> Option<String> {
    composer.read_with(cx, |composer, cx| composer.open_picker_notice(cx))
}

/// How soon the picker lists B's models once it's open: about a second (printed), with room for a
/// busy test machine; on the old app it never did while it stayed open.
const LISTED_WITHIN: Duration = Duration::from_secs(10);

#[gpui::test]
fn a_bot_on_b_opened_in_the_app_on_a_lists_bs_models_in_its_picker(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let (workspace, cx) = app_on_a(cx, &two);
    let composer = open_the_bot_and_its_picker_at_once(&workspace, cx);
    // A direct conversation on B and the bot opened from A share B's connection.
    let owner = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).client().clone());
    assert!(owner.same_connection(&two.b_from_a()));
    let opened = Instant::now();
    let models = until(cx, "B's models in the picker", LISTED_WITHIN, |cx| Some(listed(&composer, cx)).filter(|models| !models.is_empty()));
    eprintln!("B's models listed {:?} after the picker opened: {models:?}", opened.elapsed());
    assert_eq!(notice(&composer, cx), None);
    // B's, as B offers them for its conversation.
    let offered = two.on_b().offered_models_for_session(None, None, Some(SESSION)).expect("B's offer");
    assert!(models.iter().all(|model| offered.models.iter().any(|each| &each.id == model)), "{models:?} are B's: {:?}", offered.models.iter().map(|each| &each.id).collect::<Vec<_>>());
    assert!(composer.read_with(cx, |composer, _| composer.can_pick()));
}

#[gpui::test]
fn a_bot_on_b_switched_off_says_so_never_finding_for_good(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let (workspace, cx) = app_on_a(cx, &two);
    // B is switched off, then its bot opened on A: A shows the last copy it kept, saying B isn't
    // answering; what its picker says is that, never that it's still finding where it runs.
    two.stop_box("B");
    let composer = open_the_bot(&workspace, cx);
    let finding = "Finding where this conversation runs…";
    let words = until(cx, "the conversation to say B isn't answering", Duration::from_secs(120), |cx| composer.read_with(cx, |composer, _| composer.picker_notice()).filter(|words| words.as_ref() != finding));
    assert!(words.starts_with("B isn’t answering"), "in the words the conversation says it in: {words:?}");
    // (Its models can't be read from B: no chip, so no picker to open; one opened says the same.)
    if let Some(picker) = composer.update_in(cx, |composer, window, cx| composer.open_model_picker(window, cx)) {
        cx.run_until_parked();
        assert_eq!(picker.read_with(cx, |picker, _| picker.notice_shown().map(|notice| notice.to_string())), Some(words.to_string()));
    }
}

// The Computers connection can arrive after the Bots list. Both boxes and the
// relay are real; only the timing of the app's access to the peer is controlled.
// On separate machines A cannot read B's files. The test boxes share a physical
// filesystem, so reproduce that boundary by refusing A's file text requests.
struct LateConnection {
    a: BoxClient,
    peer: Arc<dyn Fn(&str) -> Option<Arc<dyn Transport>> + Send + Sync>,
}

impl Transport for LateConnection {
    fn send(&self, request: &Request) -> Result<Response> {
        if matches!(request.route(), "kuvo/file/text" | "kuvo/file/info" | "kuvo/file" | "kuvo/folders") {
            return Ok(Response {
                status: if request.route() == "kuvo/file/info" { 200 } else { 404 },
                body: serde_json::to_vec(&if request.route() == "kuvo/file/info" {
                    json!({"exists":false})
                } else if request.route() == "kuvo/folders" {
                    json!({"reason":"notFound","message":"No such folder"})
                } else {
                    json!({"reason":"fileNotFound","message":"That file isn’t there anymore."})
                }).unwrap(),
                content_type: Some("application/json".into()),
            });
        }
        self.a.transport().send(request)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        self.a.transport().open(request, hold)
    }

    fn streams(&self) -> bool { self.a.streams() }
    fn describe(&self) -> String { "A".into() }
    fn peer(&self, key: &str) -> Option<Arc<dyn Transport>> {
        (self.peer)(key)
    }
}

fn late_connection(two: &TwoComputers) -> (BoxClient, Arc<AtomicBool>) {
    let ready = Arc::new(AtomicBool::new(false));
    let (app, ready_for_peer) = (two.app(), ready.clone());
    let peer = Arc::new(move |key: &str| ready_for_peer.load(Ordering::SeqCst).then(|| app.peer(key)).flatten().map(|client| client.transport()));
    (BoxClient::new(LateConnection { a: two.app(), peer }), ready)
}

#[gpui::test]
fn a_bot_opened_before_its_computer_connection_arrives_reads_its_model(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let (client, ready) = late_connection(&two);
    let (workspace, cx) = app_on_a_with(cx, &two, client);
    let composer = open_the_bot(&workspace, cx);
    until(cx, "the bot's conversation and unknown model", LISTED_WITHIN, |cx| {
        composer.read_with(cx, |composer, _| (composer.can_pick() && composer.chip_label().as_deref() == Some("Model")).then_some(()))
    });
    let model = two.on_b().session_model_reference(SESSION, kuvo_box::messages::Where::Agents).unwrap().expect("B's model");
    ready.store(true, Ordering::SeqCst);
    // The composer's retry must use the same destination, not the nearest computer.
    until(cx, "the bot's model from B", LISTED_WITHIN, |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        composer.read_with(cx, |composer, _| (composer.model().as_ref() == Some(&model)
            && composer.chip_label().as_deref().is_some_and(|label| label != "Model")).then_some(()))
    });
}

#[gpui::test]
fn a_file_a_bot_shows_before_its_computer_connection_arrives_reads_from_that_computer(cx: &mut TestAppContext) {
    use kuvo::panel::{Kind, Load, files::Shown};
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let folder = two.b.home.join("bots").join(BOT).join("workspace/notes");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("review.md");
    let text = "# Review\n\n".to_owned() + &format!("{}\n\n", "review ".repeat(15)).repeat(1024);
    std::fs::write(&path, &text).unwrap();
    two.agents("B", "agents.seed", json!([SESSION, {
        "title": "Content Bot", "directory": folder, "metadata": {"kuvo":{"bot":BOT}},
        "messages": [{"type":"assistant","content":[{"type":"tool","id":"call_show","name":"kuvo-browser_show_in_panel","state":{
            "status":"completed","input":{"path":path},"output":format!("Sent: the file {} opens in Kuvo's side panel",path.display())
        }}]}]
    }]));
    let (client, ready) = late_connection(&two);
    let (workspace, cx) = app_on_a_with(cx, &two, client);
    open_the_bot(&workspace, cx);
    let kind = Kind::File(path.to_string_lossy().into_owned());
    let file = until(cx, "the bot's file tab", LISTED_WITHIN, |cx| {
        workspace.read_with(cx, |workspace, cx| {
            let panel = workspace.panel().read(cx);
            (panel.active().is_some_and(|tab| tab.kind == kind)).then(|| panel.file()).flatten()
        })
    });
    let failure = until(cx, "a file read while B's connection is missing", LISTED_WITHIN, |cx| {
        file.read_with(cx, |file, _| match file.read() {
            Load::Failed(why) => Some(why.clone()),
            _ => None,
        })
    });
    assert!(failure.contains("B isn’t answering"), "the failure must name B: {failure}");
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    ready.store(true, Ordering::SeqCst);
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    let shown = until(cx, "the Markdown from B", LISTED_WITHIN, |cx| file.read_with(cx, |file, _| {
        match file.read() {
            Load::Ready(Shown::Text { text, .. }) => Some(text.clone()),
            _ => None,
        }
    }));
    assert_eq!(shown, text);
}

#[gpui::test]
fn a_bots_files_opened_before_its_computer_connection_arrives_lists_its_folder(cx: &mut TestAppContext) {
    use kuvo::panel::{Kind, files::{Read, Row}};
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let path = two.b.home.join("bots").join(BOT).join("MEMORY.md");
    let (client, ready) = late_connection(&two);
    let (workspace, cx) = app_on_a_with(cx, &two, client);
    open_the_bot(&workspace, cx);
    workspace.update_in(cx, |workspace, _, cx| workspace.show_panel(Kind::Files, cx));
    let tree = until(cx, "the bot's Files tab", LISTED_WITHIN, |cx| {
        workspace.read_with(cx, |workspace, cx| {
            let panel = workspace.panel().read(cx);
            panel.place().and_then(|_| panel.files())
        })
    });
    let failure = until(cx, "a folder read while B's connection is missing", LISTED_WITHIN, |cx| {
        tree.read_with(cx, |tree, _| tree.rows().iter().find_map(|row| match row {
            Row::Note { read: Read::Failed(why), .. } => Some(why.clone()),
            Row::Note { read: Read::Unreadable(why), .. } => Some(why.message.clone()),
            _ => None,
        }))
    });
    assert!(failure.contains("B isn’t answering"), "the failure must name B: {failure}");
    ready.store(true, Ordering::SeqCst);
    // Leave Files open while the connection arrives.
    until(cx, "B's bot folder", LISTED_WITHIN, |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        tree.read_with(cx, |tree, _| tree.rows().iter().any(|row| matches!(row, Row::File { path: shown, .. } if shown.as_str() == path.to_string_lossy().as_ref())).then_some(()))
    });
}

#[gpui::test]
fn a_file_card_for_a_bot_opened_before_its_computer_connection_arrives_can_be_opened(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let folder = two.b.home.join("bots").join(BOT);
    let path = folder.join("MEMORY.md");
    let text = std::fs::read_to_string(&path).unwrap();
    two.agents("B", "agents.seed", json!([SESSION, {
        "title":"Content Bot", "directory":folder, "metadata":{"kuvo":{"bot":BOT}},
        "messages":[{"id":"msg_card","type":"assistant","content":[{"type":"tool","id":"call_card","name":"kuvo-browser_show_file","state":{
            "status":"completed","input":{"path":path},"output":format!("Shown in the conversation: the file {}",path.display())
        }}]}]
    }]));
    let (client, ready) = late_connection(&two);
    let (workspace, cx) = app_on_a_with(cx, &two, client);
    open_the_bot(&workspace, cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().unwrap().1.clone());
    // The card's file is extracted from the real conversation on B. Exercise the
    // card's metadata read and Open download without launching an external editor.
    let file = until(cx, "the bot's shown-file message", LISTED_WITHIN, |cx| view.read_with(cx, |view, _| {
        view.entries().iter().find_map(|entry| match entry {
            kuvo::entries::Entry::Steps { items, .. } => items.iter().find_map(|(step, _)| kuvo_box::shown_files::of_step(step).into_iter().next()),
            _ => None,
        })
    }));
    let owner = view.read_with(cx, |view, _| view.client().clone());
    assert!(matches!(kuvo::shown_files::read_info(&owner, &file.uri), kuvo::shown_files::InfoRead::Failed(why) if why.contains("B isn’t answering")));
    ready.store(true, Ordering::SeqCst);
    let info = kuvo::shown_files::read_info(&owner, &file.uri);
    assert!(matches!(info, kuvo::shown_files::InfoRead::Ready(info) if info.size == text.len() as u64));
    assert_eq!(owner.file_for_open(&file.uri).unwrap().0, text.as_bytes());
}

// A connection that is retired when the app's Computers list replaces it.
// Its peer is still B; it is the transport instance (not the computer) that changes.
struct RetiredConnection {
    inner: Arc<dyn Transport>,
    retired: Arc<AtomicBool>,
}

impl RetiredConnection {
    fn check(&self) -> Result<()> {
        if self.retired.load(Ordering::SeqCst) {
            Err(kuvo_box::Error::Unreachable("The connection closed.".into()))
        } else { Ok(()) }
    }
}

impl Transport for RetiredConnection {
    fn send(&self, request: &Request) -> Result<Response> {
        self.check()?;
        self.inner.send(request)
    }
    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        self.check()?;
        self.inner.open(request, hold)
    }
    fn refresh(&self) -> u64 { self.inner.refresh() }
    fn streams(&self) -> bool { self.inner.streams() }
    fn describe(&self) -> String { "B".into() }
}

#[gpui::test]
fn a_bots_open_conversation_recovers_its_model_and_files_after_its_computer_restarts(cx: &mut TestAppContext) {
    use kuvo::panel::{Kind, Load, files::{Row, Shown}};
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    a_bot_on_b(&two);
    let folder = two.b.home.join("bots").join(BOT);
    let path = folder.join("MEMORY.md");
    let seed = |model: &str| two.agents("B", "agents.seed", json!([SESSION, {
        "title":"Content Bot", "directory":folder, "model":model, "metadata":{"kuvo":{"bot":BOT}},
        "messages":[{"type":"assistant","content":[{"type":"tool","id":"call_show","name":"kuvo-browser_show_in_panel","state":{
            "status":"completed","input":{"path":path},"output":format!("Shown: the file {}",path.display())
        }}]}]
    }]));
    seed("acp-test");
    let retired = Arc::new(AtomicBool::new(false));
    let first: Arc<dyn Transport> = Arc::new(RetiredConnection { inner: two.b_from_a().transport(), retired: retired.clone() });
    let slot = Arc::new(Mutex::new(first));
    let (key, for_peer) = (two.b.key.clone(), slot.clone());
    let peer = Arc::new(move |asked: &str| (asked == key).then(|| for_peer.lock().unwrap().clone()));
    let (workspace, cx) = app_on_a_with(cx, &two, BoxClient::new(LateConnection { a: two.app(), peer }));
    let composer = open_the_bot(&workspace, cx);
    let file = until(cx, "the file the bot showed before the restart", LISTED_WITHIN, |cx| {
        workspace.read_with(cx, |workspace, cx| {
            let file = workspace.panel().read(cx).file()?;
            matches!(file.read(cx).read(), Load::Ready(Shown::Text { .. })).then_some(file)
        })
    });
    until(cx, "B's model before restart", LISTED_WITHIN, |cx| composer.read_with(cx, |composer, _| {
        composer.model().filter(|model| model.id == "acp-test")
    }));
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().unwrap().1.clone());

    // B really stops and starts, and the app's old connection is retired.
    // The same conversation, composer and tab must still be able to reach B.
    two.stop_box("B");
    retired.store(true, Ordering::SeqCst);
    until(cx, "the open conversation to say B is away", Duration::from_secs(75), |cx| {
        view.read_with(cx, |view, _| view.away().is_some().then_some(()))
    });
    let changed = "The notes after B's restart.\n";
    std::fs::write(&path, changed).unwrap();
    let new_file = folder.join("after-restart.txt");
    std::fs::write(&new_file, "New file").unwrap();
    seed("acp-fast");
    two.start_box("B");
    // The connection is explicitly replaced, as after an address/route change.
    // Clear the test app's old relay session before obtaining the fresh transport.
    two.boxes.wake();
    // The resident answers locally before its relay session is back.
    assert_eq!(two.on_b().read_text(path.to_str().unwrap()).unwrap().content, changed);
    let replacement = harness::until("B's replacement relay connection", Duration::from_secs(90), || {
        two.boxes.rows().into_iter().find(|row| row.key() == two.b.key && row.reach == kuvo_box::boxes::Reach::Connected)
            .map(|_| two.b_from_a().transport())
    });
    *slot.lock().unwrap() = replacement;

    let shown = until(cx, "the same file tab reading B after restart", Duration::from_secs(30), |cx| {
        cx.executor().advance_clock(Duration::from_secs(5));
        file.read_with(cx, |file, _| match file.read() {
            Load::Ready(Shown::Text { text, .. }) if text == changed => Some(text.clone()),
            _ => None,
        })
    });
    assert_eq!(shown, changed);
    until(cx, "B's new model in the same composer", Duration::from_secs(30), |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        composer.read_with(cx, |composer, _| composer.model().filter(|model| model.id == "acp-fast"))
    });
    workspace.update_in(cx, |workspace, _, cx| workspace.show_panel(Kind::Files, cx));
    until(cx, "B's new file in Files", Duration::from_secs(30), |cx| workspace.read_with(cx, |workspace, cx| {
        let tree = workspace.panel().read(cx).files()?;
        tree.read(cx).rows().iter().any(|row| matches!(row, Row::File { path, .. } if path.as_str() == new_file.to_string_lossy().as_ref())).then_some(())
    }));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().unwrap().1.clone()), view, "the chat wasn't reopened");
}
