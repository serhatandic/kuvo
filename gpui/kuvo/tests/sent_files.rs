//! A sent message shows what it carried the way the composer showed it (#5555): one tile each, with
//! its preview, its name and its kind and size, over the bubble, for a picture, a PDF or any other
//! file alike; never the folder its box keeps it in, and not its name written in the words (the
//! agent still gets that). Against the stand-in box, which says tiles as a box with `file.preview`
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
fn a_sent_pdf_and_picture_are_the_composers_tiles_over_the_bubble_with_no_folder_and_no_names_in_the_words(cx: &mut TestAppContext) {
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

    // The bubble says only what was written.
    let said = view.read_with(cx, |view, _| {
        let entry = &view.entries()[ix];
        kuvo::entries::units(entry, &Default::default(), None).into_iter().map(|unit| unit.text).collect::<Vec<_>>()
    });
    assert_eq!(said, ["what is in these?"]);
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
    cx.simulate_keystrokes("cmd-v");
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
    assert_eq!(said, ["look at and [Image 3]"], "a name that's no file's stays");
}
