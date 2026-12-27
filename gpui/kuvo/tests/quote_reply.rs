//! Selecting a reply's words offers "Ask in side chat · Quote" (#5123). Quote opens a reply box
//! under the selection; what's written there, and pictures pasted in it (#5156), join the message
//! as a quote chip ("With reply", × to take it off), and quotes stack. The message goes as every
//! app writes a quote. Ask in side chat opens a new side chat with the words quoted. Against the
//! stand-in box; the mouse, keys and pastes through the window.

use gpui::{ClipboardEntry, ClipboardItem, Entity, ExternalPaths, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::selection::UnitId;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1400.), px(1600.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_signup", window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (workspace, view, cx)
}

fn at(view: &Entity<ConversationView>, row: &str, path: &[u32], needle: &str, end: bool, cx: &mut VisualTestContext) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let units = view.units();
        let (_, units) = units.iter().find(|(key, _)| key.as_ref() == row).unwrap();
        let unit = units.iter().find(|unit| unit.path.as_slice() == path).unwrap();
        let offset = unit.text.find(needle).unwrap_or_else(|| panic!("{needle:?} isn't in {:?}", unit.text)) + if end { needle.len() } else { 0 };
        view.selection().point_for(&UnitId::new(row.to_owned(), path), offset).unwrap()
    })
}

/// Drags over `from` … `to` in the reply's paragraph.
fn select(view: &Entity<ConversationView>, from: &str, to: &str, cx: &mut VisualTestContext) {
    let (start, end) = (at(view, "msg_s2#3", &[3, 0], from, false, cx), at(view, "msg_s2#3", &[3, 0], to, true, cx));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn shows(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

#[gpui::test]
fn quote_opens_a_reply_box_whose_reply_and_pictures_join_the_message_as_a_chip(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, view, cx) = open(cx, stand_in.clone());
    select(&view, "When the server", "(the email is taken)", cx);
    assert!(shows(cx, "selection-side-chat") && shows(cx, "selection-quote"), "Ask in side chat · Quote");

    // Quote: a reply box under the selection, the keyboard in it.
    let selected_bottom = at(&view, "msg_s2#3", &[3, 0], "(the email is taken)", true, cx).y;
    click(cx, "selection-quote");
    let reply = cx.debug_bounds("quote-reply-card").expect("the reply box");
    assert!(reply.top() >= selected_bottom, "under the selection: {reply:?} / {selected_bottom:?}");
    assert!(!shows(cx, "selection-card"), "the bar goes as the box opens");
    cx.simulate_input("Should it say which field?");

    // A picture pasted there goes with the message, named in the reply (#5156).
    let folder = tempfile::tempdir().unwrap();
    let form = folder.path().join("form.png");
    std::fs::write(&form, b"png").unwrap();
    cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths([form.clone()].into_iter().collect()))] });
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    assert_eq!(composer.read_with(cx, |composer, _| composer.reply_attached().to_vec()), [form.clone()], "attached to the reply");
    assert!(shows(cx, "attached-0"), "its tile shown in the reply box");

    // Return: the quote joins the message as a chip, "With reply"; the box goes, and the keyboard
    // is back in the composer.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!shows(cx, "quote-reply-card"));
    assert!(shows(cx, "quote-0") && shows(cx, "quote-with-reply-0"));
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [form.clone()], "its picture goes with the message");

    // Quotes stack: another, with no reply.
    select(&view, "the error path", "calls", cx);
    click(cx, "selection-quote");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shows(cx, "quote-1") && !shows(cx, "quote-with-reply-1"), "a second chip, without a reply");

    // Sent as every app writes quotes: each quote, its reply under it, then the words.
    cx.simulate_input("Thanks");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let body = stand_in.seen_at("POST", "kuvo/sessions/ses_signup/send").last().and_then(|seen| seen.body.clone()).expect("sent");
    assert_eq!(body["words"], "> When the server answers 409 (the email is taken)\n\nShould it say which field? [form.png]\n\n> the error path calls\n\nThanks");
    assert_eq!(body["files"].as_array().map(Vec::len), Some(1), "the picture pasted in the reply went with it");
    assert!(!shows(cx, "quotes"), "gone with the message");
}

#[gpui::test]
fn a_quote_chip_comes_off_with_its_x_and_its_replys_pictures_with_it(cx: &mut TestAppContext) {
    let (_, view, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-quote");
    let folder = tempfile::tempdir().unwrap();
    let form = folder.path().join("form.png");
    std::fs::write(&form, b"png").unwrap();
    // (Dropped on the box, as a picture dragged from the Finder.)
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    composer.update(cx, |composer, cx| composer.attach_to_reply(vec![form.clone()], cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    click(cx, "unquote-0");
    assert!(!shows(cx, "quote-0"));
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()), "the picture its reply named went with it");
    // Escape, or a click outside, lets a reply box go without adding anything.
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-quote");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shows(cx, "quote-reply-card") && !shows(cx, "quote-0"));
    // A click outside lets an empty one go; one with words stays, so they aren't lost.
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-quote");
    cx.simulate_input("Keep");
    click(cx, "composer-card");
    assert!(shows(cx, "quote-reply-card"), "written in: kept");
    composer.update(cx, |composer, cx| composer.cancel_reply(cx));
    cx.run_until_parked();
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-quote");
    click(cx, "composer-card");
    assert!(!shows(cx, "quote-reply-card"), "empty: let go");
}

#[gpui::test]
fn ask_in_side_chat_opens_a_new_side_chat_with_the_words_quoted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, view, cx) = open(cx, stand_in.clone());
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-side-chat");
    let side = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).expect("a side chat, open in the panel");
    assert_eq!(side.read_with(cx, |side, cx| side.quoted(cx)), ["When the server answers 409 (the email is taken)"]);
    assert!(shows(cx, "quote-0"), "the quote over its field");
    assert!(view.read_with(cx, |view, _| view.selected_text().is_empty()), "the selection let go");
    // Asked: the question goes with the quote ahead of it.
    cx.simulate_input("Which status code is right?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // (A side chat of its own: its first message goes to it, the quote ahead of its words.)
    let started = stand_in.starts().last().cloned().expect("a side chat started");
    assert_eq!(started["side"], serde_json::json!("ses_signup"));
    let side = started["session"].as_str().unwrap().to_owned();
    let asked = stand_in.seen_at("POST", &format!("kuvo/sessions/{side}/send")).last().and_then(|seen| seen.body.clone());
    let asked = asked.map(|body| body.to_string()).unwrap_or_default();
    assert!(asked.contains("> When the server answers 409 (the email is taken)\\n\\nWhich status code is right?"), "{asked}");
}

#[gpui::test]
fn a_picture_added_to_the_message_while_a_reply_is_written_keeps_each_name_on_its_own_picture(cx: &mut TestAppContext) {
    let (_, view, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let folder = tempfile::tempdir().unwrap();
    let (form, page) = (folder.path().join("form.png"), folder.path().join("page.png"));
    std::fs::write(&form, b"png").unwrap();
    std::fs::write(&page, b"png").unwrap();
    select(&view, "When the server", "(the email is taken)", cx);
    click(cx, "selection-quote");
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    composer.update(cx, |composer, cx| composer.attach_to_reply(vec![form.clone()], cx));
    cx.run_until_parked();
    // A picture dropped on the composer meanwhile is the message's first: the reply's moves up.
    composer.update(cx, |composer, cx| composer.attach_named([page.clone()], cx));
    cx.run_until_parked();
    let (field, reply) = composer.read_with(cx, |composer, cx| (composer.field().read(cx).text().to_owned(), composer.reply_field().map(|field| field.read(cx).text().to_owned())));
    assert_eq!((field.as_str(), reply.as_deref()), ("[page.png] ", Some("[form.png] ")), "each named by its file, wherever it's added");
    composer.update(cx, |composer, cx| composer.commit_reply(cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [page, form], "each picture where its name says");
    assert_eq!(composer.read_with(cx, |composer, _| composer.quotes()[0].response.clone()), "[form.png]");
}
