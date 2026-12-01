//! The model picker of a bot on another of your computers, in the app on A (#5309): two real boxes
//! joined as a real setup joins (`kuvo_box/tests/two_computers/harness.rs`), the bot and its
//! conversation on B, the app on A opening its conversation and its picker as you would, as soon
//! as its model chip shows. The picker lists B's models once the conversation knows where it runs
//! on B, without being opened again; with B switched off, it says so, never "Finding…" for good.
//! (The order is the user's: the model chip read from B before the conversation's first answer,
//! which takes a few trips more.)
//!
//! Needs the box built (`scripts/cargo-box.sh build -p kuvo-box`) and `node` on the PATH.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::area::Area;
use kuvo::areas::Reading;
use kuvo::composer::Composer;
use kuvo::workspace::Workspace;
use kuvo_ui::{Appearance, Theme};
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
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = two.app();
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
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
