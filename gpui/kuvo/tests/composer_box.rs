//! The composer as approved for #5269: the rounded box holds only what you write (quotes, the
//! attachments' tiles, the field) and Send at its right; +, the model with its effort and mode mark
//! and the status slot sit on a row under it, the slot spinning while the agent works and a ring
//! of how full the context is while idle. Every attachment is the same tile, drawn from what its
//! box says of it. The conversation's notices and its composer's are said in one slot over it
//! (#5103), and a subagent's composer is a session's. Against the stand-in box (which names and
//! previews files as a box does, reading them from this computer's disk); keys, pastes and clicks
//! go through the window.

use gpui::{Bounds, ClipboardEntry, ClipboardItem, Entity, ExternalPaths, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.0;

fn window(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// `session` open, read now, and its composer with the keyboard.
fn open(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> Entity<Composer> {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    composer
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let point = at(cx, selector).center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left() - px(0.5) && inner.right() <= outer.right() + px(0.5) && inner.top() >= outer.top() - px(0.5) && inner.bottom() <= outer.bottom() + px(0.5)
}

fn paste_files(paths: &[std::path::PathBuf], cx: &mut VisualTestContext) {
    cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().cloned().collect()))] });
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
}

fn written(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> String {
    composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned())
}

/// Empty, typed and at work: the box holds the field and Send; the row under it holds +, the
/// model and the status slot, and doesn't move as you type a line or a run starts.
#[gpui::test]
fn the_box_holds_only_what_you_write_and_the_row_under_it_the_rest(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    stand_in.set_context("ses_signup", json!({ "used": 76_000, "window": 200_000, "summarizeAt": 160_000 }));
    stand_in.set_running("ses_signup", false);
    let (workspace, cx) = window(cx, stand_in.clone());
    let composer = open(&workspace, "ses_signup", cx);

    // Empty.
    let card = at(cx, "composer-card");
    assert!(inside(at(cx, "composer-field-line"), card) && inside(at(cx, "send"), card), "the field and Send in the box");
    let line = at(cx, "attach").center().y;
    for each in ["attach", "model-chip", "composer-status"] {
        let control = at(cx, each);
        assert!(control.top() >= card.bottom(), "{each} is on the row under the box, not in it");
        assert!((control.center().y - line).abs() < px(0.5), "{each} is on the row's line");
    }
    assert!(at(cx, "attach").right() < at(cx, "model-chip").left(), "+ on the left, the model on the right");
    assert!(!shown(cx, "mode-chip"), "the mode belongs in the model card");
    // Idle: the status slot is a ring of how full its context is (76k of the 160k it's summarized at).
    assert!(shown(cx, "composer-context-48"), "the context ring, 48% round");
    assert!(!shown(cx, "composer-working"));

    // Typed: the words in the box; the row stays where it was.
    cx.simulate_input("Move the model out of the box");
    cx.run_until_parked();
    assert_eq!(written(&composer, cx), "Move the model out of the box");
    assert!(inside(at(cx, "composer-field-line"), at(cx, "composer-card")));
    assert!((at(cx, "attach").center().y - line).abs() < px(0.5), "the row didn't move");

    // At work: the ring stays, no spinner (the conversation says it works: #5381); nothing on
    // the row moves.
    let model = at(cx, "model-chip");
    composer.update(cx, |composer, cx| composer.set_running(true, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "composer-working") && shown(cx, "composer-context-48"));
    assert_eq!(at(cx, "model-chip"), model, "the model chip stays put");
}

/// The ring's full circle is where the conversation is summarized, else its model's window. Past
/// it, it stays full. A limit set or let go on Activity's bar moves it at once, while the agent works.
#[gpui::test]
fn the_context_rings_full_circle_is_the_limit_thats_set(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = window(cx, stand_in.clone());
    let composer = open(&workspace, "ses_signup", cx);
    for (used, limit, percent) in [
        (150_000, Some(300_000), 50),
        (276_000, Some(300_000), 92),
        (310_000, Some(300_000), 100),
        (276_000, None, 28),
        (276_000, Some(0), 28),
        (500_000, Some(2_000_000), 50),
    ] {
        stand_in.set_context("ses_signup", json!({ "used": used, "window": 1_000_000, "summarizeAt": limit }));
        composer.update(cx, |composer, cx| composer.read_at_once(cx));
        cx.run_until_parked();
        assert!(shown(cx, &format!("composer-context-{percent}")), "{used} with the limit {limit:?} is {percent}% round");
    }

    // No limit, then 300k set on the Activity card, then its own let go for the setting's 400k.
    let control = |value: &str, effective: Option<u64>| json!({
        "kind": "text", "label": "Summarize at", "suffix": "k", "value": value, "placeholder": "400k", "line": "Summarizes",
        "can": true, "canFollow": !value.is_empty(), "followTitle": "Follow Settings", "effective": effective, "maxTokens": 967_000,
    });
    let context = |limit: Option<u64>| json!({ "used": 276_000, "window": 1_000_000, "summarizeAt": limit });
    stand_in.set_context("ses_signup", context(None));
    stand_in.set_summarize("ses_signup", control("", None));
    for (value, now, limit) in [("300", "300", 300_000), ("", "", 400_000)] {
        stand_in.summary_reply("ses_signup", value, json!({ "id": "ses_signup", "context": context(Some(limit)), "summarize": control(now, Some(limit)) }));
    }
    composer.update(cx, |composer, cx| {
        composer.read_at_once(cx);
        composer.set_running(true, cx);
    });
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "composer-context-28"), "no limit yet: 276k of 1M");
    click(cx, "summary-change");
    cx.simulate_input("300");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "composer-context-92"), "276k of the 300k just set");
    let bar = at(cx, "activity-context-pause").center();
    cx.simulate_mouse_down(bar, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(bar, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "composer-context-69"), "276k of the setting's 400k");
}

/// The +'s square is as tall as the row's chips, so it's as easy to hit (#5381; its mark is drawn
/// a size up, which the shots show).
#[gpui::test]
fn the_plus_is_as_tall_as_the_rows_other_controls(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    let (workspace, cx) = window(cx, stand_in.clone());
    open(&workspace, "ses_signup", cx);
    let (attach, model) = (at(cx, "attach"), at(cx, "model-chip"));
    assert_eq!(attach.size.height, model.size.height, "the + is as tall as the chips");
    assert_eq!(attach.size.width, attach.size.height, "and square");
}

/// An attachment's tile sits as far in from the box's left as from its top (#5384: the left was
/// twice the top), and the words you type still start where they did.
#[gpui::test]
fn an_attachments_tile_is_inset_alike_on_every_side(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = window(cx, stand_in.clone());
    let composer = open(&workspace, "ses_signup", cx);
    let field = at(cx, "composer-field-line");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, b"notes").unwrap();
    composer.update(cx, |composer, cx| composer.attach(vec![path], cx));
    cx.run_until_parked();
    let (card, tiles) = (at(cx, "composer-card"), at(cx, "attachments"));
    assert_eq!(tiles.left() - card.left(), tiles.top() - card.top(), "the tile's inset: {tiles:?} in {card:?}");
    assert_eq!(at(cx, "composer-field-line").left(), field.left(), "the field line didn't move");
}

/// Keep the draft text constant so wrapping file references can't move the field.
#[gpui::test]
fn many_attachments_scroll_in_one_row_clear_of_the_count_and_field(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx, StandIn::at(Replies::Never, NOW));
    cx.simulate_resize(size(px(960.), px(900.)));
    let composer = open(&workspace, "ses_signup", cx);
    cx.simulate_input("Draft");
    let folder = tempfile::tempdir().unwrap();
    let scroll = |cx: &mut VisualTestContext, by: f32| {
        let position = at(cx, "attachment-tiles").center();
        cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(by), px(0.))), ..Default::default() });
        cx.run_until_parked();
    };
    let mut baseline = None;
    let mut added = 0;
    for count in [1, 8, 20] {
        let files: Vec<_> = (added..count).map(|i| {
            if i % 2 == 0 {
                let path = folder.path().join(format!("shot-{i}.png"));
                image::RgbImage::new(40, 30).save(&path).unwrap();
                path
            } else {
                let path = folder.path().join(format!("notes-{i}.txt"));
                std::fs::write(&path, b"notes").unwrap();
                path
            }
        }).collect();
        composer.update(cx, |composer, cx| composer.attach(files, cx));
        added = count;
        cx.run_until_parked();

        let card = at(cx, "composer-card");
        let strip = at(cx, "attachments");
        let field = at(cx, "composer-field");
        assert_eq!(*baseline.get_or_insert((card, strip, field)), (card, strip, field));
        assert!(inside(strip, card) && inside(field, card) && strip.bottom() <= field.top());
        let first = at(cx, "attached-0");
        let viewport = at(cx, "attachment-tiles");
        assert!(inside(viewport, strip) && inside(first, viewport));
        assert!(field.right() <= at(cx, "send").left());
        let mut right = viewport.left();
        for i in 0..count {
            let tile = at(cx, &format!("attached-{i}"));
            assert_eq!(tile.top(), first.top());
            assert_eq!(tile.size, first.size);
            assert!(tile.left() >= right);
            assert!(inside(at(cx, &format!("detach-{i}")), tile));
            right = tile.right();
        }
        if count == 1 {
            assert!(!shown(cx, "attachments-count"));
            continue;
        }

        let badge = at(cx, "attachments-count");
        assert!(inside(badge, strip) && viewport.right() <= badge.left());
        assert!(right > viewport.right());
        scroll(cx, -3000.);
        let last = at(cx, &format!("attached-{}", count - 1));
        assert!(inside(last, viewport), "{last:?} in {viewport:?}");
        assert_eq!(at(cx, "attachments-count"), badge);
        assert_eq!(at(cx, "composer-field"), field);
        scroll(cx, 3000.);
    }
}

/// A conversation whose box gives no context reading (lokum's GPT-6.1 Terra bot, #5381): the
/// row's controls end where the ring would have, with no empty slot after them.
#[gpui::test]
fn with_no_context_reading_the_rows_controls_end_the_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    stand_in.set_context("ses_signup", json!({ "used": 76_000, "window": 200_000 }));
    let (workspace, cx) = window(cx, stand_in.clone());
    let composer = open(&workspace, "ses_signup", cx);
    let (row, ring) = (at(cx, "composer-row"), at(cx, "composer-status"));
    assert!(ring.right() <= row.right() && row.right() - ring.right() <= px(2.), "the ring ends the row");

    composer.update(cx, |composer, cx| composer.take_context(None, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "composer-status"), "no empty slot");
    let (row, model) = (at(cx, "composer-row"), at(cx, "model-chip"));
    assert!(row.right() - model.right() <= px(2.), "the model chip ends the row: {model:?} in {row:?}");
}

/// Every attachment is the same tile in the box, over the field: a preview its box made (a
/// picture, a code file's and a log's first lines, a sheet's cells, else its kind's mark), its name
/// and its box's words for its kind and size; each named in the words by its file name.
#[gpui::test]
fn every_attachment_is_one_kind_of_tile_drawn_from_what_its_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = window(cx, stand_in.clone());
    let composer = open(&workspace, "ses_signup", cx);
    let folder = tempfile::tempdir().unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = folder.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let png = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(40, 30, image::Rgb([10, 122, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let files: [(&str, Vec<u8>, &str); 5] = [
        ("shot.png", png, "PNG"),
        ("main.rs", b"pub fn main() {\n    println!(\"hi\");\n}\n".to_vec(), "Rust"),
        ("crash.log", b"15:02:46 INFO started\n15:02:47 ERROR composer\n".to_vec(), "Log"),
        ("weeks.csv", b"Week,Sent\n47,1204\n".to_vec(), "Sheet"),
        ("shots.zip", b"PK\x03\x04".to_vec(), "ZIP"),
    ];
    let paths: Vec<_> = files.iter().map(|(name, bytes, _)| file(name, bytes)).collect();
    paste_files(&paths, cx);
    assert_eq!(written(&composer, cx), "[shot.png] [main.rs] [crash.log] [weeks.csv] [shots.zip] ", "each named in the words by its file name");

    let card = at(cx, "composer-card");
    let field = at(cx, "composer-field-line");
    let top = at(cx, "attached-0").top();
    for tile in 0..5 {
        let bounds = at(cx, &format!("attached-{tile}"));
        assert!(inside(bounds, card), "tile {tile} is in the box");
        assert!(bounds.bottom() <= field.top(), "tile {tile} is over the field");
        assert!((bounds.top() - top).abs() < px(0.5), "one row of tiles");
        assert!((f32::from(bounds.size.width) - 88.).abs() < 0.5, "every tile the same width");
    }
    // What each shows, as its box said it.
    assert!(shown(cx, "tile-picture-0"), "the picture's preview");
    assert!(shown(cx, "tile-lines-1") && shown(cx, "tile-lines-2"), "the code's and the log's first lines");
    assert!(shown(cx, "tile-cells-3"), "the sheet's first cells");
    assert!(shown(cx, "tile-mark-4"), "nothing to show: its kind's mark");
    for (tile, (name, bytes, label)) in files.iter().enumerate() {
        let detail = format!("{label} · {}", kuvo_box::display_words::file_size(bytes.len() as u64));
        assert!(shown(cx, &format!("attached-name-{name}")), "{name} under its tile");
        assert!(shown(cx, &format!("attached-detail-{tile}-{detail}")), "{name}: {detail}");
    }
    // Its × takes it off, and its name out of the words.
    click(cx, "detach-1");
    assert_eq!(written(&composer, cx), "[shot.png] [crash.log] [weeks.csv] [shots.zip] ");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().len()), 4);
}

/// A file is named the moment it's attached, before its box answers, so one sent at once goes under
/// a name of its own; a file coming back with its words (a message taken back to edit) keeps the
/// name they write it as.
#[gpui::test]
fn a_file_is_named_at_once_and_one_coming_back_keeps_the_name_its_words_say(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx, StandIn::at(Replies::Never, NOW));
    let composer = open(&workspace, "ses_signup", cx);
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, second) = (one.path().join("notes.md"), two.path().join("notes.md"));
    std::fs::write(&first, b"# One").unwrap();
    std::fs::write(&second, b"# Two").unwrap();
    composer.update(cx, |composer, cx| composer.attach_named([first.clone(), second.clone()], cx));
    // (Before its box has answered.)
    let named = composer.read_with(cx, |composer, _| (composer.reference(&first).map(str::to_owned), composer.reference(&second).map(str::to_owned)));
    assert_eq!(named, (Some("notes.md".to_owned()), Some("notes (2).md".to_owned())), "named at once, apart");
    cx.run_until_parked();
    composer.update(cx, |composer, cx| composer.detach(0, cx));
    composer.update(cx, |composer, cx| composer.detach(0, cx));
    cx.run_until_parked();
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));

    // Taken back to edit: "[notes (2).md]" in its words, its file the only one now.
    let file = kuvo_box::parts::File { uri: kuvo_box::parts::File::at(&second).uri, name: Some("notes (2).md".into()) };
    composer.update(cx, |composer, cx| composer.restore("Compare with [notes (2).md]", &[file], cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.reference(&second).map(str::to_owned)), Some("notes (2).md".to_owned()), "the name its words say");
    let chips = composer.read_with(cx, |composer, cx| composer.field().read(cx).atoms().len());
    assert_eq!(chips, 1, "so its name in the words is its chip");
}

/// A quote is a one-line row in the box, over the field; its × takes it off.
#[gpui::test]
fn a_quote_is_a_row_in_the_box_over_the_field(cx: &mut TestAppContext) {
    let (workspace, cx) = window(cx, StandIn::at(Replies::Never, NOW));
    let composer = open(&workspace, "ses_signup", cx);
    composer.update(cx, |composer, cx| composer.quote("Notices move above the box, in one slot.", cx));
    cx.run_until_parked();
    let (card, quote, field) = (at(cx, "composer-card"), at(cx, "quote-0"), at(cx, "composer-field-line"));
    assert!(inside(quote, card), "in the box");
    assert!(quote.bottom() <= field.top(), "over the field");
    assert!(f32::from(quote.size.height) <= 32.5, "one line");
    click(cx, "unquote-0");
    assert!(!shown(cx, "quote-0") && composer.read_with(cx, |composer, _| composer.quotes().is_empty()));
}

/// Its computer away and a Stop that couldn't go: both said in the one slot, on the row under the
/// box after the + (#5449: it floated over the conversation's last lines), the warning first and
/// "+1" saying the other; typing lets the warning go and "isn't answering" stays until the
/// computer answers (a warning used to stick and hide it, #5103).
/// #5494: keep the +, both notices (one displayed, +1 reachable), the retained model and
/// thinking level, permissions, and context ring when known all on the existing row.
/// The notice's words must give way first; the +1 must remain clickable/hoverable and neither
/// overlap nor squeeze the model to zero width. The row must not grow, move or cover the transcript.
#[gpui::test]
fn isnt_answering_and_a_warning_share_one_slot_and_neither_hides_the_other(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.set_context("ses_releases", json!({"used":76000,"window":200000}));
    let (workspace, cx) = window(cx, stand_in.clone());
    open(&workspace, "ses_releases", cx);
    devbox.set_down(true);
    stand_in.setup_away("key_devbox", NOW - 5.0 * MINUTE, false);
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    let composer = open(&workspace, "ses_releases", cx);
    let away = "devbox isn’t answering · seen 5m";
    assert_eq!(composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string())).as_deref(), Some(away));
    assert!(shown(cx, "composer-quiet") && !shown(cx, "conversation-notices-more"), "alone, it's said");
    let (slot, card, attach, model) = (at(cx, "conversation-notices"), at(cx, "composer-card"), at(cx, "attach"), at(cx, "model-chip"));
    assert!(slot.top() >= card.bottom(), "on the row under the box, never over the conversation");
    assert!(slot.left() >= attach.right() && slot.right() <= model.left(), "between the + and the model");
    assert!((slot.center().y - attach.center().y).abs() < px(1.), "on the row's line");
    let row = at(cx, "composer-row");
    assert!(slot.top() >= row.top() && slot.bottom() <= row.bottom(), "inside the row, on the page's own ground: it covers no line of the conversation");

    // Stop, with its computer away: it didn't stop, said as a warning, first.
    composer.update(cx, |composer, cx| composer.set_running(true, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let warning = composer.read_with(cx, |composer, _| composer.note().map(|note| (note.text.to_string(), note.warning)));
    assert!(warning.as_ref().is_some_and(|(text, warning)| text.starts_with("It didn’t stop") && *warning), "{warning:?}");
    assert!(shown(cx, "composer-note") && !shown(cx, "composer-quiet"), "the warning first");
    assert!(shown(cx, "conversation-notices-more"), "+1 for the other");
    let more_bounds = at(cx, "conversation-notices-more");
    let model_bounds = at(cx, "model-chip");
    let notice_bounds = at(cx, "conversation-notices");
    assert!(model_bounds.size.width > px(0.) && more_bounds.right() <= model_bounds.left() && more_bounds.right() <= notice_bounds.right(), "+1 must not overlap or hide the retained model: {more_bounds:?} / {model_bounds:?} / {notice_bounds:?}");
    for selector in ["model-chip-name-Claude Opus 5.5", "model-chip-effort-High", "composer-context-38"] {
        let bounds = at(cx, selector);
        assert!(bounds.size.width > px(0.) && bounds.left() >= model_bounds.left() && bounds.right() <= row.right(), "{selector} must remain visible on the row: {bounds:?}");
    }
    let more = more_bounds.center();
    cx.simulate_mouse_move(more, None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, &format!("tooltip-Showing a saved copy · {away}")), "the saved copy and why, as you point at +1");
    let (now, line) = (at(cx, "composer-row"), at(cx, "conversation-notices"));
    assert_eq!(now, row, "and the row doesn't grow or move");
    assert!(line.top() >= now.top() && line.bottom() <= now.bottom(), "the notice and its +1 inside it");
    // +1 shows the other in its place, its words in full as you point at them.
    click(cx, "conversation-notices-more");
    assert!(shown(cx, "composer-quiet") && !shown(cx, "composer-note"), "the other, in its place");
    assert!(shown(cx, "conversation-retry"), "the saved copy can be checked again");
    assert_eq!(at(cx, "composer-row"), row);

    // Typing lets the warning go; its computer not answering is still said.
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.note().map(|note| note.text.to_string())).as_deref(), Some(away));
    assert!(!shown(cx, "composer-note") && shown(cx, "composer-quiet"));
    assert!(bounds(cx, "composer-notices").is_none(), "one slot: none of the composer's own in a conversation");
}

/// A subagent's composer is a session's: the same box, as wide and in the same place, the same
/// row (its model and mode said, not picked); one that takes no messages keeps the row under its
/// note (#39).
#[gpui::test]
fn a_subagents_composer_is_a_sessions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.subagent_of("ses_sub", "ses_signup");
    stand_in.set_model_state("ses_sub", json!({ "model": { "providerID": "anthropic", "id": "claude-haiku-4-5" }, "name": "Haiku 4.5", "runs": true, "fixed": true }));
    let (workspace, cx) = window(cx, stand_in.clone());
    open(&workspace, "ses_signup", cx);
    let row = ["attach", "model-chip", "composer-status"];
    let session = (at(cx, "composer-card"), row.map(|each| bounds(cx, each).map(|each| each.center().y)));
    open(&workspace, "ses_sub", cx);
    let card = at(cx, "composer-card");
    assert_eq!((card.left(), card.size.width, card.bottom()), (session.0.left(), session.0.size.width, session.0.bottom()), "the same box, in the same place");
    assert_eq!(row.map(|each| bounds(cx, each).map(|each| each.center().y)), session.1, "the same row");
    assert!(!shown(cx, "mode-chip"), "a fixed model also has just one chip");

    // One that takes none: its note in the box's place, the row still under it.
    stand_in.set_facts("ses_sub", |facts| facts["messages"] = json!({ "via": "none", "note": "Claude Code's Explore agents can't take messages." }));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    let note = at(cx, "subagent-no-messages");
    assert!(!shown(cx, "composer-card"));
    assert!(shown(cx, "open-parent"), "its note, with Open");
    // #5462: the row under it offers nothing that sends or changes: no +, no attach, no mode, no
    // picker; the model and its level, where known, are still said, as they are.
    assert!(at(cx, "model-chip").top() >= note.bottom(), "the model on the row under its note");
    for gone in ["attach", "composer-attach", "mode-chip"] {
        assert!(!shown(cx, gone), "{gone} isn't offered where nothing can be sent");
    }
    assert!(shown(cx, "model-chip-name-Haiku 4.5"), "its model's name");
    // Its level only once it's known: none was picked, and its box doesn't say which one it uses.
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_words("Haiku 4.5".into()).effort), None);
    assert!(!shown(cx, "model-chip-effort-Default"), "no level is made up");
    stand_in.set_model_state("ses_sub", json!({ "model": { "providerID": "anthropic", "id": "claude-haiku-4-5" }, "name": "Haiku 4.5", "runs": true, "fixed": true, "effectiveEffort": "high" }));
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-chip-effort-High"), "a known level is said");
    click(cx, "model-chip");
    assert!(!shown(cx, "model-picker"), "the model isn't picked here");
    cx.simulate_keystrokes("secondary-shift-m");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"), "nor with its key");
}
