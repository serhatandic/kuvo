//! A picture attached in a composer is a chip where its name is written (#5116): the words keep
//! its name, "[Image 1]", as the agent reads it, but it's drawn as an "Image 1" pill the caret
//! steps over whole, and one Backspace takes the chip and the picture with it, the later ones a
//! number down. Against the stand-in box; files pasted and keys pressed through the window.

use gpui::{ClipboardEntry, ClipboardItem, Entity, ExternalPaths, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext) -> (Entity<Composer>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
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
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (composer, cx)
}

/// Files copied in the Finder, pasted.
fn paste_files(paths: &[std::path::PathBuf], cx: &mut VisualTestContext) {
    cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(paths.iter().cloned().collect()))] });
    cx.simulate_keystrokes("cmd-v");
    cx.run_until_parked();
}

fn written(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, std::ops::Range<usize>) {
    composer.read_with(cx, |composer, cx| {
        let field = composer.field().read(cx);
        (field.text().to_owned(), field.selection())
    })
}

#[gpui::test]
fn a_pictures_name_is_a_chip_one_backspace_takes_with_its_picture(cx: &mut TestAppContext) {
    let (composer, cx) = open(cx);
    let folder = tempfile::tempdir().unwrap();
    let (fridge, shelf) = (folder.path().join("fridge.png"), folder.path().join("shelf.png"));
    std::fs::write(&fridge, b"png").unwrap();
    std::fs::write(&shelf, b"png").unwrap();
    paste_files(&[fridge.clone()], cx);
    cx.simulate_input("what's here?");
    paste_files(&[shelf.clone()], cx);
    assert_eq!(written(&composer, cx).0, "[Image 1] what's here? [Image 2] ");
    // Drawn as chips: "Image 1" and "Image 2", in their names' places.
    let chips = composer.read_with(cx, |composer, cx| composer.field().read(cx).atoms().into_iter().map(|atom| (atom.range, atom.shown.replace('\u{a0}', " "))).collect::<Vec<_>>());
    assert_eq!(chips, [(0..9, " Image 1".to_owned()), (23..32, " Image 2".to_owned())]);

    // The caret steps over a chip whole, never into it.
    cx.simulate_keystrokes("cmd-left right");
    assert_eq!(written(&composer, cx).1, 9..9, "past the whole chip");
    cx.simulate_keystrokes("left");
    assert_eq!(written(&composer, cx).1, 0..0, "back before it");

    // One Backspace after the first chip takes it, and its picture; the second is Image 1 now.
    cx.simulate_keystrokes("right backspace");
    assert_eq!(written(&composer, cx), (" what's here? [Image 1] ".to_owned(), 0..0), "the chip gone whole, the other renamed, the caret where it was");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [shelf.clone()], "its picture went with it");
    // (Not undone: the name would come back for a picture that's gone.)
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(written(&composer, cx).0, " what's here? [Image 1] ");

    // So does one at the end, by Backspace from after it.
    cx.simulate_keystrokes("cmd-down backspace backspace");
    assert_eq!(written(&composer, cx).0, " what's here? ");
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));
}
