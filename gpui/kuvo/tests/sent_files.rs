//! A sent message shows what it carried the way the composer showed it (#5555): one tile each, with
//! its preview, its name and its kind and size, over the bubble, for a picture, a PDF or any other
//! file alike; never the folder its box keeps it in. Its words keep each file's name where it was
//! written, drawn as the composer drew it, so what was said about each stays beside it, on its way,
//! sent, and opened again. Against the stand-in box, which says tiles as a box with `file.preview`
//! does; a PDF kept in a folder of its own and a picture carried in the message, as a box keeps them.

use base64::Engine as _;
use gpui::{ClipboardEntry, ClipboardItem, Entity, ExternalPaths, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_recipes", window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (view, cx)
}

fn picture() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(40, 30).write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

/// The row of `message` in the conversation.
fn row(view: &Entity<ConversationView>, message: &str, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == message)).expect("the message is a row")
}

/// A message of yours as its box keeps it: `words`, with the picture it carried and the PDF it kept
/// in a folder of its own (`parts.paths`).
fn sent(stand_in: &StandIn, words: &str, pdf: &std::path::Path) -> Vec<u8> {
    let png = picture();
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": words,
        "files": [{ "mime": "image/png", "name": "Pasted Image 01.22.28.png", "source": { "type": "uri", "uri": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png)) } }],
        "metadata": { "kuvo": { "parts": { "words": words, "paths": [pdf.to_string_lossy()] } } },
    }));
    png
}

#[gpui::test]
fn a_sent_pdf_and_picture_are_the_composers_tiles_over_the_bubble_with_no_folder_and_their_names_where_written(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let kept = folder.path().join("dd13b45d");
    std::fs::create_dir_all(&kept).unwrap();
    let pdf = kept.join("kasım.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n/Type /Page\n").unwrap();
    // (The words name the PDF first, then the picture: the order they were attached in.)
    let png = sent(&stand_in, "[kasım.pdf] [Pasted Image 01.22.28.png] what is in these?", &pdf);
    let (view, cx) = open(cx, stand_in);
    let ix = row(&view, "msg_sent", cx);

    // One tile each, named by its file alone, with its kind and size under it, as the composer's.
    assert!(bounds(cx, "attached-name-kasım.pdf").is_some(), "the PDF's name");
    assert!(bounds(cx, "attached-name-dd13b45d/kasım.pdf").is_none(), "never the folder it is kept in");
    let detail = format!("attached-detail-{}-PDF · 1 page", (ix + 1) * 1000);
    assert!(bounds(cx, &detail).is_some(), "the PDF's kind and pages: {detail}");
    let detail = format!("attached-detail-{}-PNG · {}", (ix + 1) * 1000 + 1, kuvo_box::display_words::file_size(png.len() as u64));
    assert!(bounds(cx, &detail).is_some(), "the picture's kind and size: {detail}");
    assert!(bounds(cx, &format!("tile-picture-{}", (ix + 1) * 1000 + 1)).is_some(), "the picture's preview");

    // In the order they were attached, one row, over the bubble.
    let (first, second) = (bounds(cx, &format!("attached-{}", (ix + 1) * 1000)).unwrap(), bounds(cx, &format!("attached-{}", (ix + 1) * 1000 + 1)).unwrap());
    assert!(first.right() <= second.left() + px(0.5) && first.top() == second.top(), "the PDF, then the picture, side by side");
    let bubble = bounds(cx, &format!("bubble-{ix}")).expect("the bubble");
    assert!(second.bottom() <= bubble.top() + px(0.5), "over the bubble");

    // The bubble says what was written, each file's name where it stands.
    let said = view.read_with(cx, |view, _| {
        let entry = &view.entries()[ix];
        kuvo::entries::units(entry, &Default::default(), None).into_iter().map(|unit| unit.text).collect::<Vec<_>>()
    });
    assert_eq!(said, ["[kasım.pdf] [Pasted Image 01.22.28.png] what is in these?"]);
    assert!(bounds(cx, &format!("sent-name-{ix}-kasım.pdf-0")).is_some() && bounds(cx, &format!("sent-name-{ix}-Pasted Image 01.22.28.png-0")).is_some(), "both names drawn as the composer drew them");
}

/// A sent picture's tile is its box's small picture of it, as the composer's was: the whole file is
/// read only once it's opened, or where its box has no small one.
#[gpui::test]
fn a_sent_pictures_tile_doesnt_read_the_whole_picture(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let shot = folder.path().join("a shot.png");
    std::fs::write(&shot, picture()).unwrap();
    let uri = kuvo_box::pictures::file_uri(&shot.to_string_lossy());
    stand_in.put_file(&shot.to_string_lossy(), picture());
    let odd = "/home/sam/odd.tiff";
    stand_in.put_file(odd, picture());
    for (id, name, uri) in [("msg_sent", "a shot.png", uri), ("msg_odd", "odd.tiff", kuvo_box::pictures::file_uri(odd))] {
        stand_in.add_message("ses_recipes", json!({
            "type": "user", "id": id, "time": { "created": NOW - 60_000.0 }, "text": format!("[{name}] look"),
            "files": [{ "mime": "image/png", "name": name, "source": { "type": "uri", "uri": uri } }],
            "attachments": [{ "name": name, "kind": "picture", "kindLabel": "PNG", "uri": null, "file": 0, "written": { "start": 0, "end": name.len() + 2 } }],
        }));
    }
    let (view, cx) = open(cx, stand_in.clone());
    let whole = |name: &str| stand_in.seen().iter().filter(|seen| seen.path.starts_with("kuvo/file?") && seen.path.contains(name)).count();
    let at = (row(&view, "msg_sent", cx) + 1) * 1000;
    assert!(bounds(cx, &format!("tile-picture-{at}")).is_some() && bounds(cx, &format!("attached-detail-{at}-PNG · {}", kuvo_box::display_words::file_size(picture().len() as u64))).is_some());
    assert_eq!(whole("shot.png"), 0, "{:?}", stand_in.seen().iter().map(|seen| seen.path.clone()).collect::<Vec<_>>());
    // (This one's tile couldn't be said.)
    let other = (row(&view, "msg_odd", cx) + 1) * 1000;
    assert!(bounds(cx, &format!("tile-picture-{other}")).is_some());
    assert_eq!(whole("odd.tiff"), 1);

    let tile = bounds(cx, &format!("attached-{at}")).unwrap();
    cx.simulate_click(tile.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(whole("shot.png"), 1, "opened, it's read whole");
}

/// The same PDF in the composer and sent: the same name, kind and pages.
#[gpui::test]
fn a_sent_pdfs_tile_says_what_the_composers_did(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let pdf = folder.path().join("kasım.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n/Type /Page\n/Type /Page\n").unwrap();
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": "[kasım.pdf]",
        "metadata": { "kuvo": { "parts": { "words": "[kasım.pdf]", "paths": [pdf.to_string_lossy()] } } },
    }));
    let (view, cx) = open(cx, stand_in);
    let ix = row(&view, "msg_sent", cx);
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths([pdf.clone()].into_iter().collect()))] });
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert!(bounds(cx, "attached-0").is_some() && bounds(cx, "attached-detail-0-PDF · 2 pages").is_some(), "the composer's tile");
    assert!(bounds(cx, &format!("attached-detail-{}-PDF · 2 pages", (ix + 1) * 1000)).is_some(), "the sent tile's kind and pages, as the composer's");
    // (A message with only its file, no words: no bubble, only its tile, and its time and Edit.)
    assert!(bounds(cx, &format!("bubble-{ix}")).is_none(), "nothing written, no bubble");
    assert!(view.read_with(cx, |view, _| kuvo::entries::files_only(&view.entries()[ix]).is_some()), "its row of actions, as one of only files");
}

/// A sent file that's gone says so on its tile, as a picture that's gone does (#5557): "Not found",
/// and nothing to open.
#[gpui::test]
fn a_sent_file_thats_gone_says_so_on_its_tile(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let gone = folder.path().join("dd13b45d").join("kasım.pdf");
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": "[kasım.pdf] read this",
        "metadata": { "kuvo": { "parts": { "words": "[kasım.pdf] read this", "paths": [gone.to_string_lossy()] } } },
    }));
    let (view, cx) = open(cx, stand_in);
    let at = (row(&view, "msg_sent", cx) + 1) * 1000;
    assert!(bounds(cx, "attached-name-kasım.pdf").is_some(), "its tile, by its name");
    assert!(bounds(cx, &format!("attached-detail-{at}-Not found")).is_some(), "says it's gone");
}

/// One that was there when its tile was drawn, and is gone when it's opened, says so then: a click
/// that opens nothing is never silent (#5557).
#[gpui::test]
fn a_sent_file_gone_by_the_time_its_opened_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = tempfile::tempdir().unwrap();
    let pdf = folder.path().join("kasım.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n/Type /Page\n").unwrap();
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": "[kasım.pdf]",
        "metadata": { "kuvo": { "parts": { "words": "[kasım.pdf]", "paths": [pdf.to_string_lossy()] } } },
    }));
    let (view, cx) = open(cx, stand_in);
    let at = (row(&view, "msg_sent", cx) + 1) * 1000;
    assert!(bounds(cx, &format!("attached-detail-{at}-PDF · 1 page")).is_some(), "there at first");
    std::fs::remove_file(&pdf).unwrap();
    let tile = bounds(cx, &format!("attached-{at}")).unwrap();
    cx.simulate_click(tile.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, &format!("attached-detail-{at}-Not found")).is_some(), "says it's gone");
}

/// A box that says a message's files (`attachments`, #5557) is drawn as it says: the file it names
/// in the words, with its kind and size, though the message keeps no path the app could have found
/// it by, and its name out of the words.
#[gpui::test]
fn a_message_whose_box_says_its_files_is_drawn_as_said(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let words = "look at [data.csv] and [Image 3]";
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": words,
        "metadata": { "kuvo": { "parts": { "words": words } } },
        "attachments": [{ "name": "data.csv", "kind": "sheet", "kindLabel": "Sheet", "size": 2048, "written": { "start": 8, "end": 18 } }],
    }));
    let (view, cx) = open(cx, stand_in);
    let ix = row(&view, "msg_sent", cx);
    assert!(bounds(cx, &format!("attached-detail-{}-Sheet · 2 KB", (ix + 1) * 1000)).is_some(), "its kind and size, as its box said");
    let said = view.read_with(cx, |view, _| {
        kuvo::entries::units(&view.entries()[ix], &Default::default(), None).into_iter().map(|unit| unit.text).collect::<Vec<_>>()
    });
    assert_eq!(said, ["look at [data.csv] and [Image 3]"], "as written");
    assert!(bounds(cx, &format!("sent-name-{ix}-data.csv-0")).is_some(), "the file's name, as the composer drew it");
    assert!(bounds(cx, &format!("sent-name-{ix}-Image 3-0")).is_none(), "a name that's no file's stays as typed");
}

/// Where row `key`'s words show `needle`'s start, as drawn.
fn drawn_at(view: &Entity<ConversationView>, key: &str, needle: &str, cx: &mut VisualTestContext) -> gpui::Point<gpui::Pixels> {
    view.read_with(cx, |view, _| {
        let units = view.units();
        let (_, units) = units.iter().find(|(row, _)| row.as_ref() == key).expect("the row's words");
        let offset = units[0].text.find(needle).unwrap_or_else(|| panic!("{needle:?} isn't in {:?}", units[0].text));
        view.selection().point_for(&kuvo_ui::selection::UnitId::new(key.to_owned(), &[0]), offset).expect("drawn")
    })
}

/// The last line's part of `name`'s chip in row `ix` (a long name may wrap).
fn name_chip(cx: &mut VisualTestContext, ix: usize, name: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    (0..4).rev().find_map(|part| bounds(cx, &format!("sent-name-{ix}-{name}-{part}")))
}

/// The user's nine pictures alike in name, each written before what was said about it, as the
/// box of a bot on another computer keeps them (`attachments`, each `[name]`'s place): reopened,
/// every name shows in the bubble, whole, on the line of its own comment, in order; the tiles stay
/// over it, nine; a "[name]" typed that's no file's stays as typed. Selecting, Copy and ↑ take the
/// words as written.
#[gpui::test]
fn nine_pictures_alike_keep_their_names_beside_their_comments_when_opened_again(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let stand_in = StandIn::at(Replies::Never, NOW);
    let names: Vec<String> = (30..39).map(|n| format!("Pasted Image 2026-12-12 at 10.25.{n}.png")).collect();
    let comments: Vec<String> = (1..=9).map(|n| format!("comment {n} on this one")).collect();
    let mut words = String::new();
    let mut said = Vec::new();
    for (n, name) in names.iter().enumerate() {
        let start = words.len();
        words.push_str(&format!("[{name}] {}\n", comments[n]));
        said.push(json!({ "name": name, "kind": "picture", "kindLabel": "PNG", "size": 3, "file": n, "uri": null, "written": { "start": start, "end": start + name.len() + 2 } }));
    }
    words.push_str("keep [this] as typed");
    let png = base64::engine::general_purpose::STANDARD.encode(picture());
    let files: Vec<serde_json::Value> = names.iter().map(|name| json!({ "mime": "image/png", "name": name, "source": { "type": "uri", "uri": format!("data:image/png;base64,{png}") } })).collect();
    stand_in.add_message("ses_recipes", json!({
        "type": "user", "id": "msg_sent", "time": { "created": NOW - 60_000.0 }, "text": words, "files": files,
        "metadata": { "kuvo": { "parts": { "words": words } } }, "attachments": said,
    }));
    let (view, cx) = open(cx, stand_in);
    cx.simulate_resize(size(px(1200.), px(1400.)));
    cx.run_until_parked();
    let ix = row(&view, "msg_sent", cx);
    let bubble = bounds(cx, &format!("bubble-{ix}")).expect("the bubble");

    // Each name in the bubble, on the line its own comment starts, in order.
    let mut above = None;
    for (name, comment) in names.iter().zip(&comments) {
        let chip = name_chip(cx, ix, name).unwrap_or_else(|| panic!("{name} drawn in the bubble"));
        assert!(bubble.contains(&chip.origin) && chip.bottom() <= bubble.bottom(), "{name} in the bubble");
        let said = drawn_at(&view, "msg_sent", comment, cx);
        assert!(chip.top() <= said.y && said.y <= chip.bottom() && chip.right() <= said.x, "{name} just before {comment:?}: {chip:?} {said:?}");
        assert!(above.is_none_or(|above: gpui::Bounds<gpui::Pixels>| above.bottom() <= chip.top()), "{name} under the one before");
        above = Some(chip);
    }
    assert!(name_chip(cx, ix, "this").is_none(), "a [name] that's no file's stays as typed");
    // The nine tiles stay, over the bubble, in order.
    for n in 0..9 {
        let tile = bounds(cx, &format!("attached-{}", (ix + 1) * 1000 + n)).unwrap_or_else(|| panic!("tile {n}"));
        assert!(tile.bottom() <= bubble.top() + px(0.5), "tile {n} over the bubble");
    }

    // Selected and copied as written, the name with what was said about it.
    let units = view.read_with(cx, |view, _| kuvo::entries::units(&view.entries()[ix], &Default::default(), None).into_iter().map(|unit| unit.text).collect::<Vec<_>>());
    assert_eq!(units, [words.clone()]);
    let copied = view.read_with(cx, |view, _| kuvo::entries::copyable(&view.entries()[ix]).map(|(text, _)| text));
    assert_eq!(copied.as_deref(), Some(words.as_str()), "Copy takes it as written");
    let (from, to) = (drawn_at(&view, "msg_sent", &format!("[{}]", names[3]), cx), drawn_at(&view, "msg_sent", &format!("[{}]", names[4]), cx));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_keystrokes("secondary-c");
    cx.run_until_parked();
    let clipboard = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert_eq!(clipboard, format!("[{}] {}\n", names[3], comments[3]), "the name and its comment, selected");

    // ↑ brings it back as written, to edit.
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), words);
}

/// Yours on its way (here its box turned it down: it stays, as it was): two files of one name
/// ("notes.md", the second written "[notes (2).md]") each named where it was written, beside what
/// was said about it, and a "[name]" typed that's no file's as typed.
#[gpui::test]
fn names_alike_stay_where_written_while_its_on_its_way(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let refusal = "It can't take messages now.";
    stand_in.refuse_sends(refusal);
    let folder = tempfile::tempdir().unwrap();
    let (first, second) = (folder.path().join("a/notes.md"), folder.path().join("b/notes.md"));
    for path in [&first, &second] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"# notes").unwrap();
    }
    let (view, cx) = open(cx, stand_in);
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    for (path, said) in [(&first, "the first one"), (&second, "the second one, see [todo]")] {
        cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths([path.clone()].into_iter().collect()))] });
        cx.simulate_keystrokes("secondary-v");
        cx.run_until_parked();
        cx.simulate_input(said);
        if path == &first {
            cx.simulate_keystrokes("shift-enter");
        }
    }
    let written = "[notes.md] the first one\n[notes (2).md] the second one, see [todo]";
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), written);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let ix = view.read_with(cx, |view, _| view.entries().iter().position(|entry| matches!(entry, kuvo::entries::Entry::Outgoing { .. }))).expect("yours, as it was");
    let key = view.read_with(cx, |view, _| view.entries()[ix].key().to_owned());
    let units = view.read_with(cx, |view, _| kuvo::entries::units(&view.entries()[ix], &Default::default(), None));
    let [message, title, detail] = units.as_slice() else {
        panic!("expected the message and a separate selectable notice, got {units:?}");
    };
    assert_eq!(message.text, written);
    assert!(!title.text.is_empty());
    assert_eq!(detail.text, refusal);
    for (name, said) in [("notes.md", "the first one"), ("notes (2).md", "the second one")] {
        let chip = name_chip(cx, ix, name).unwrap_or_else(|| panic!("{name} drawn"));
        let at = drawn_at(&view, &key, said, cx);
        assert!(chip.top() <= at.y && at.y <= chip.bottom() && chip.right() <= at.x, "{name} just before {said:?}");
    }
    assert!(name_chip(cx, ix, "todo").is_none(), "typed brackets stay as typed");
}

#[gpui::test]
fn a_large_sent_photo_uses_a_tile_sized_preview_and_opens_whole(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (view, cx) = open(cx, stand);
    let before = cx.update(|_, cx| kuvo_ui::Pictures::held(cx));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(1920, 1200).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
    let mut chat = kuvo_box::Conversation::new("ses_recipes", kuvo_box::Where::Agents);
    let row = json!({"type":"user", "id":"large", "time":{"created": NOW}, "text":"This screen",
        "files":[{"mime":"image/png","name":"screen.png","data":data}]});
    chat.catch_up(vec![serde_json::from_value(row).unwrap()], None, &[], Some(false));
    view.update(cx, |view, cx| view.take(kuvo_box::ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    let extra = cx.update(|_, cx| kuvo_ui::Pictures::held(cx)) - before;
    assert!((1..=300 * 200 * 4).contains(&extra), "one small tile kept {extra} decoded bytes");
    view.update_in(cx, |view, window, cx| view.open_picture("large#0", window, cx));
    cx.run_until_parked();
    assert!(cx.update(|_, cx| kuvo_ui::Pictures::held(cx)) >= 1920 * 1200 * 4);
}
