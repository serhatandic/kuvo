//! New Bot as someone uses it, against the stand-in box: a new bot is a new chat. What's written
//! first makes it, on the computer picked under the message box, its chat opens and it starts on
//! those words; nothing written is lost where it couldn't be made. Clicks and keys go through the
//! window as AppKit hands them on.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::bots::NewBotPage;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const WORDS: &str = "Every Monday at 9, tell me what changed in our repositories";

fn open(cx: &mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    cx.dispatch_action(kuvo::area::ShowBots);
    (workspace, cx)
}

/// New Bot, opened from the sidebar's +.
fn new_bot(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<NewBotPage> {
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots"));
    page.update(cx, |page, cx| page.new_bot(cx))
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

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// What was sent to make bots, in order.
fn asked(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/bots").into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

/// The bots on `stand_in`'s computer, by name, with their conversations.
fn session_of(stand_in: &StandIn, name: &str) -> Option<String> {
    BoxClient::new(stand_in.clone()).bots_said().unwrap().bots.into_iter().find(|bot| bot.name == name).map(|bot| bot.session)
}

fn told(stand_in: &StandIn, session: &str) -> Vec<Value> {
    stand_in.messages_of(session).into_iter().filter(|message| message["type"] == "user").map(|message| message["text"].clone()).collect()
}

/// The name and the message as they're written now.
fn written(new: &Entity<NewBotPage>, cx: &mut VisualTestContext) -> (String, String) {
    new.read_with(cx, |new, cx| (new.name().read(cx).text().to_owned(), new.composer().read(cx).field().read(cx).text().to_owned()))
}

fn look(new: &Entity<NewBotPage>, cx: &mut VisualTestContext) -> Look {
    new.read_with(cx, |new, _| new.look().cloned()).expect("a face")
}

fn json_of(look: &Look) -> Value {
    let mut value = json!({ "color": look.color, "shape": look.shape, "face": look.face });
    // (As it's told: what an older Kuvo knows, with the colour itself beside it.)
    let (color, paint) = kuvo_protocol::bot_look::told(&look.color);
    value["color"] = json!(color);
    if let Some(paint) = paint {
        value["paint"] = json!(paint);
    }
    if let Some(material) = &look.material {
        value["material"] = json!(material);
    }
    value
}

fn open_bot(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()))
}

fn ready_made() -> Vec<Value> {
    ["garden", "bugs", "notes", "prices"]
        .into_iter()
        .map(|id| {
            let mut bot = StandIn::catalog_bot();
            bot["id"] = json!(id);
            bot["title"] = json!(format!("The {id} bot"));
            bot
        })
        .collect()
}

#[gpui::test]
fn return_makes_a_bot_that_names_itself_opens_its_chat_and_starts_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    let face = look(&new, cx);
    // The caret is in the message box already.
    cx.simulate_input(WORDS);
    press(cx, "enter");

    let sent = asked(&stand_in);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].get("job").is_none(), "the first message must stay in the chat");
    assert_eq!(sent[0]["firstWords"], "Every Monday at 9");
    // Only the name travels with creation, even for a long opening message.
    let bytes = |body: &Value| serde_json::to_vec(body).unwrap().len();
    let mut base = sent[0].clone();
    base.as_object_mut().unwrap().remove("firstWords");
    assert_eq!(bytes(&sent[0]) - bytes(&base), 33);
    let plain = bytes(&base);
    base["job"] = json!({ "details": WORDS });
    assert_eq!(bytes(&base) - plain, 80);
    assert_eq!(sent[0]["look"], json_of(&face), "the face shown is the one it has");
    for left_out in ["name", "startJob", "template", "personality", "project"] {
        assert!(sent[0].get(left_out).is_none(), "{left_out}: {}", sent[0]);
    }
    let session = session_of(&stand_in, "Every Monday at 9").expect("called after its first words until it names itself");
    assert_eq!(told(&stand_in, &session), [json!(WORDS)], "told once");
    assert!(open_bot(&workspace, cx).is_some() && shown(cx, "bot-chat-title"));

    // The next one starts blank, with a face no bot has.
    let new = new_bot(&workspace, cx);
    assert_eq!(written(&new, cx), (String::new(), String::new()));
    let next = look(&new, cx);
    assert_ne!((&next.color, &next.shape), (&face.color, &face.shape));
}

#[gpui::test]
fn a_name_a_face_and_a_model_are_yours_to_pick(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    // Pressed, its face shows its colors and shapes; it changes as they're picked.
    click(cx, "new-face");
    assert!(shown(cx, "new-looks-card"));
    // Its colours in even rows, black and white beside graphite.
    let tops: Vec<_> = kuvo_protocol::bot_look::COLORS.iter().map(|color| bounds(cx, &format!("new-color-{color}")).unwrap()).collect();
    assert!(tops.iter().all(|at| tops.iter().filter(|other| other.top() == at.top()).count() > 3), "none left alone");
    assert!(tops[9..].windows(2).all(|two| two[0].top() == two[1].top() && two[0].left() < two[1].left()));
    click(cx, "new-color-pink");
    click(cx, "new-shape-gem");
    assert_eq!((look(&new, cx).color.as_str(), look(&new, cx).shape.as_str()), ("pink", "gem"));
    click(cx, "new-material-matrix");
    assert_eq!(look(&new, cx).material.as_deref(), Some("matrix"));
    press(cx, "escape");
    assert!(!shown(cx, "new-looks-card"));
    // Shuffled: another color and another shape, at once.
    let before = look(&new, cx);
    click(cx, "new-shuffle");
    let face = look(&new, cx);
    assert_eq!(face.material, before.material, "of what it was made of");
    assert!(face.color != before.color && face.shape != before.shape);

    click(cx, "model-chip");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    click(cx, "model-effort-xhigh");
    // Return in the name goes on to what it should do while nothing's written there.
    click(cx, "new-name");
    cx.simulate_input("Mira Two");
    press(cx, "enter");
    assert!(asked(&stand_in).is_empty());
    cx.simulate_input(WORDS);
    assert_eq!(written(&new, cx), ("Mira Two".into(), WORDS.into()));
    // And makes it once there is.
    click(cx, "new-name");
    press(cx, "enter");
    let sent = asked(&stand_in).pop().expect("made");
    assert_eq!((&sent["name"], &sent["look"]), (&json!("Mira Two"), &json_of(&face)));
    assert_eq!(sent["model"], json!({ "providerID": "openai", "id": "gpt-6", "variant": "xhigh" }));
}

/// The face opens by keyboard too: ← → go through its colors, ↑ ↓ its shapes.
#[gpui::test]
fn the_keyboard_opens_the_face_and_changes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    click(cx, "new-face");
    let first = look(&new, cx);
    press(cx, "right");
    press(cx, "down");
    let other = look(&new, cx);
    assert!(other.color != first.color && other.shape != first.shape && other.face == first.face);
    press(cx, "left up");
    assert_eq!(look(&new, cx), first);
    press(cx, "escape");
    // The keyboard is back in the message box.
    cx.simulate_input("Hello");
    assert_eq!(written(&new, cx).1, "Hello");
}

#[gpui::test]
fn its_computer_stopping_loses_nothing_and_return_tries_there_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert!(!devbox.seen_at("GET", "kuvo/bots/templates").is_empty(), "what a bot can be there is devbox's to say");
    assert!(shown(cx, "model-chip"), "devbox's own models");
    click(cx, "new-name");
    cx.simulate_input("Watcher");
    press(cx, "enter");
    cx.simulate_input(WORDS);
    let (face, card) = (look(&new, cx), bounds(cx, "composer-card"));
    devbox.bots_changeable(false);
    press(cx, "enter");
    assert!(shown(cx, "new-error"), "why, in its computer's words");
    devbox.set_down(true);
    press(cx, "enter");
    assert!(shown(cx, "new-error") && open_bot(&workspace, cx).is_none());
    assert_eq!((written(&new, cx), look(&new, cx)), (("Watcher".into(), WORDS.into()), face));
    assert_eq!(bounds(cx, "composer-card"), card, "the box stays where it is");
    // Left out of the list since, it's still where the bot is made.
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).page().unwrap().clone());
    page.update(cx, |page, cx| page.set_runs_on(Vec::new(), NOW, cx));
    cx.run_until_parked();

    devbox.set_down(false);
    devbox.bots_changeable(true);
    press(cx, "enter");
    assert!(!shown(cx, "new-error"));
    let sent = asked(&devbox);
    assert!(sent.len() >= 2 && sent.iter().all(|each| each == &sent[0]), "the same bot asked for again, so it's made once: {sent:?}");
    assert!(asked(&stand_in).is_empty(), "never on this computer instead");
    let session = session_of(&devbox, "Watcher").expect("on devbox");
    // (Sent as any message to a bot there: this computer's box carries it over.)
    stand_in.delivery_round();
    assert_eq!(told(&devbox, &session), [json!(WORDS)]);
    assert!(open_bot(&workspace, cx).is_some());
}

#[gpui::test]
fn a_suggestion_fills_it_in_and_emptying_the_message_takes_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots(ready_made());
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    assert!(shown(cx, "new-suggestion-notes") && !shown(cx, "new-suggestion-prices"), "three, on one line");
    let offered = BoxClient::new(stand_in.clone()).bot_templates().unwrap().templates.into_iter().find(|each| each.id == "garden").unwrap();
    let card = bounds(cx, "composer-card");
    click(cx, "new-suggestion-garden");
    assert_eq!(written(&new, cx), (offered.name.clone(), offered.instructions.clone()));
    assert_eq!(Some(look(&new, cx)), offered.look);
    assert!(!shown(cx, "new-suggestions"));
    assert_eq!(bounds(cx, "composer-card"), card, "nothing moves as they go");
    // Emptied, it's blank again.
    press(cx, "secondary-a backspace");
    assert_eq!(written(&new, cx), (String::new(), String::new()));
    assert!(shown(cx, "new-suggestions"));

    // As it was suggested: its own short line stays with it.
    click(cx, "new-suggestion-garden");
    press(cx, "enter");
    let sent = asked(&stand_in).pop().unwrap();
    assert_eq!((&sent["template"], &sent["personality"], &sent["job"]), (&json!("garden"), &json!(offered.personality), &json!({ "line": offered.job, "details": offered.instructions })));

    // Changed: the words are yours, and so is its line.
    let new = new_bot(&workspace, cx);
    click(cx, "new-suggestion-garden");
    press(cx, "secondary-a");
    cx.simulate_input("Only the tomatoes.");
    press(cx, "enter");
    let sent = asked(&stand_in).pop().unwrap();
    assert_eq!((&sent["template"], &sent["job"]), (&json!("garden"), &json!({ "details": "Only the tomatoes." })));
    drop(new);
}

/// The suggestion changed after it filled this in: no bot is made from what wasn't shown. Its new
/// words come in where they're still its own, and it's said that they're new. What you wrote stays,
/// and the bot is then made from that alone, as no suggestion's.
#[gpui::test]
fn a_suggestion_that_changed_since_is_shown_again_before_a_bot_is_made_from_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let changes = |words: &str, version: &str| {
        let mut bots = ready_made();
        let garden = bots.iter_mut().find(|bot| bot["id"] == "garden").unwrap();
        (garden["instructions"], garden["version"]) = (json!(words), json!(version));
        stand_in.catalog_bots(bots);
    };
    changes("Water the garden.", "1");
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    let error = |cx: &mut VisualTestContext| new.read_with(cx, |new, _| new.error().map(str::to_owned)).unwrap_or_default();
    click(cx, "new-suggestion-garden");
    let name = written(&new, cx).0;
    changes("Dig up the garden.", "1");
    press(cx, "enter");
    assert!(shown(cx, "new-error") && open_bot(&workspace, cx).is_none());
    assert_eq!(written(&new, cx), (name.clone(), "Dig up the garden.".into()));
    assert_eq!(error(cx), format!("“{name}” changed since you picked it. Its new words are filled in: read them first."));

    // What changed isn't in its words: said too, with where it's seen.
    changes("Dig up the garden.", "2");
    press(cx, "enter");
    assert!(open_bot(&workspace, cx).is_none());
    assert_eq!(error(cx), format!("“{name}” changed since you picked it. See what it comes with in Marketplace first."));

    press(cx, "secondary-a");
    cx.simulate_input("Only the tomatoes.");
    assert!(!shown(cx, "new-error"));
    changes("Sell the garden.", "2");
    press(cx, "enter");
    assert!(open_bot(&workspace, cx).is_none());
    assert_eq!(written(&new, cx).1, "Only the tomatoes.");
    assert_eq!(error(cx), format!("“{name}” changed since you picked it. Your words stay, and the bot is made from them alone."));
    press(cx, "enter");
    assert!(!shown(cx, "new-error") && open_bot(&workspace, cx).is_some());
    let made = asked(&stand_in).pop().unwrap();
    assert!(made.get("template").is_none() && made.get("digest").is_none(), "{made}");
}

/// Any other failure, with a suggestion that changed meanwhile: the change is what's said, so a
/// second press never takes one that wasn't shown.
#[gpui::test]
fn a_change_found_after_another_failure_is_said_before_the_next_press_counts(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots(ready_made());
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    click(cx, "new-suggestion-garden");
    press(cx, "secondary-a");
    cx.simulate_input("Only the tomatoes.");
    stand_in.bots_changeable(false);
    let mut bots = ready_made();
    bots.iter_mut().find(|bot| bot["id"] == "garden").unwrap()["instructions"] = json!("Sell the garden.");
    stand_in.catalog_bots(bots);
    press(cx, "enter");
    assert!(open_bot(&workspace, cx).is_none());
    let error = new.read_with(cx, |new, _| new.error().map(str::to_owned)).unwrap_or_default();
    assert!(error.contains("changed since you picked it"), "{error}");
    stand_in.bots_changeable(true);
    press(cx, "enter");
    assert!(open_bot(&workspace, cx).is_some());
    assert!(asked(&stand_in).pop().unwrap().get("template").is_none());
}

/// Computers on an earlier Kuvo: one that needs a name is sent the same first words, and one that
/// keeps no job gets it as its first message all the same.
#[gpui::test]
fn an_older_computer_makes_it_too(cx: &mut TestAppContext) {
    for lacks in [&[kuvo_box::bots::MAKE_UNNAMED][..], &[kuvo_box::bots::MAKE_UNNAMED, kuvo_box::bots::MAKE_JOB]] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_lacks(lacks);
        let (workspace, cx) = open(cx, &stand_in);
        new_bot(&workspace, cx);
        cx.simulate_input(WORDS);
        press(cx, "enter");
        let sent = asked(&stand_in).pop().unwrap();
        assert!(sent.get("job").is_none());
        assert_eq!(sent["name"], "Every Monday at 9");
        let session = session_of(&stand_in, "Every Monday at 9").unwrap();
        assert_eq!(told(&stand_in, &session), [json!(WORDS)]);
        assert!(open_bot(&workspace, cx).is_some());
    }
}

#[gpui::test]
fn left_while_its_made_it_still_starts_and_you_stay_where_you_are(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    cx.simulate_input(WORDS);
    let held = new.update(cx, |new, _| new.hold_next());
    press(cx, "enter");
    press(cx, "enter");
    assert_eq!(written(&new, cx).1, WORDS, "there until it's made");
    click(cx, "bot-bot_mira");
    assert_eq!(open_bot(&workspace, cx).as_deref(), Some("bot_mira"));
    drop(held);
    cx.run_until_parked();
    assert_eq!(asked(&stand_in).len(), 1, "made once");
    assert_eq!(open_bot(&workspace, cx).as_deref(), Some("bot_mira"));
    let session = session_of(&stand_in, "Every Monday at 9").unwrap();
    assert_eq!(told(&stand_in, &session), [json!(WORDS)]);
    let new = new_bot(&workspace, cx);
    assert_eq!(written(&new, cx).1, "");
}

#[gpui::test]
fn what_you_wrote_is_there_when_you_come_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    cx.simulate_input(WORDS);
    let face = look(&new, cx);
    click(cx, "bot-bot_mira");
    let new = new_bot(&workspace, cx);
    assert_eq!((written(&new, cx).1.as_str(), look(&new, cx)), (WORDS, face));
    assert!(asked(&stand_in).is_empty());
}

#[gpui::test]
fn its_files_go_with_the_first_message(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let list = folder.path().join("suppliers.csv");
    std::fs::write(&list, "name,price\n").unwrap();
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    cx.simulate_input("Keep this up to date");
    new.update(cx, |new, cx| new.composer().clone().update(cx, |composer, cx| composer.attach([list.clone()], cx)));
    press(cx, "enter");
    assert!(session_of(&stand_in, "Keep this up to date").is_some());
    let sends: Vec<_> = stand_in.seen().into_iter().filter(|seen| seen.method == "POST" && seen.path.contains("/send")).filter_map(|seen| seen.body).collect();
    assert_eq!(sends.len(), 1);
    assert!(sends[0].to_string().contains("suppliers.csv"), "{}", sends[0]);

    // One that's gone by then: nothing is made, and it says so.
    let new = new_bot(&workspace, cx);
    cx.simulate_input("Keep this up to date too");
    new.update(cx, |new, cx| new.composer().clone().update(cx, |composer, cx| composer.attach([list.clone()], cx)));
    drop(folder);
    press(cx, "enter");
    assert!(shown(cx, "new-error") && asked(&stand_in).len() == 1);
    assert_eq!(new.read_with(cx, |new, cx| new.composer().read(cx).attached().len()), 1);
}

#[gpui::test]
fn suggestions_that_couldnt_be_read_stop_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots(ready_made());
    stand_in.catalog_readable(false);
    let (workspace, cx) = open(cx, &stand_in);
    new_bot(&workspace, cx);
    assert!(shown(cx, "new-failed") && shown(cx, "new-face-blank"));
    cx.simulate_input(WORDS);
    assert!(!shown(cx, "new-failed"));
    press(cx, "enter");
    let sent = asked(&stand_in).pop().unwrap();
    assert!(sent.get("look").is_none(), "its computer picks the face");
    assert!(open_bot(&workspace, cx).is_some());

    new_bot(&workspace, cx);
    stand_in.catalog_readable(true);
    click(cx, "new-failed-retry");
    assert!(shown(cx, "new-suggestions") && shown(cx, "new-face"));
}

#[gpui::test]
fn with_no_model_to_start_on_it_says_so_and_makes_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.nothing_runs();
    let (workspace, cx) = open(cx, &stand_in);
    let new = new_bot(&workspace, cx);
    cx.simulate_input(WORDS);
    press(cx, "enter");
    assert!(shown(cx, "new-note") && asked(&stand_in).is_empty());
    assert_eq!(written(&new, cx).1, WORDS);
}

#[gpui::test]
fn one_computer_has_none_to_pick_and_a_narrow_window_holds_it_all(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.computers_alone();
    stand_in.catalog_bots(ready_made());
    let (workspace, cx) = open(cx, &stand_in);
    new_bot(&workspace, cx);
    assert!(!shown(cx, "runs-on-chip"));
    cx.simulate_resize(size(px(550.), px(900.)));
    cx.run_until_parked();
    assert!(shown(cx, "new-suggestion-bugs") && !shown(cx, "new-suggestion-notes"), "two where there's room for two");
    for selector in ["new-face", "new-shuffle", "new-name", "composer-card", "model-chip", "new-suggestions"] {
        let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector}"));
        assert!(at.left() >= px(0.) && at.right() <= px(550.), "{selector}: {at:?}");
    }
}
