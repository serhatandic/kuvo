//! A file attached in a composer is a chip where its name is written (#5116, #5269): the words
//! keep its name, "[crash.log]", as the agent reads it, but it's drawn as a pill the caret steps
//! over whole, and one Backspace takes the chip and the file with it. Its box names it (a second
//! "notes.md" is "notes (2).md"). Against the stand-in box, which names files as a box does;
//! files pasted and keys pressed through the window.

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
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
}

fn written(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, std::ops::Range<usize>) {
    composer.read_with(cx, |composer, cx| {
        let field = composer.field().read(cx);
        (field.text().to_owned(), field.selection())
    })
}

#[gpui::test]
fn an_attachments_name_is_a_chip_one_backspace_takes_with_its_file(cx: &mut TestAppContext) {
    let (composer, cx) = open(cx);
    let folder = tempfile::tempdir().unwrap();
    let (fridge, log) = (folder.path().join("fridge.png"), folder.path().join("crash.log"));
    std::fs::write(&fridge, b"png").unwrap();
    std::fs::write(&log, b"15:02 INFO started\n").unwrap();
    paste_files(&[fridge.clone()], cx);
    cx.simulate_input("what's in");
    paste_files(&[log.clone()], cx);
    // Every attachment named by its file name, a picture or not (#5269).
    assert_eq!(written(&composer, cx).0, "[fridge.png] what's in [crash.log] ");
    // Drawn as chips, in their names' places.
    let chips = composer.read_with(cx, |composer, cx| composer.field().read(cx).atoms().into_iter().map(|atom| (atom.range, atom.shown)).collect::<Vec<_>>());
    assert_eq!(chips, [(0..12, " fridge.png ".to_owned()), (23..34, " crash.log ".to_owned())]);

    // The caret steps over a chip whole, never into it.
    cx.simulate_keystrokes("home right");
    assert_eq!(written(&composer, cx).1, 12..12, "past the whole chip");
    cx.simulate_keystrokes("left");
    assert_eq!(written(&composer, cx).1, 0..0, "back before it");

    // One Backspace after the first chip takes it, and its picture; the other keeps its name.
    cx.simulate_keystrokes("right backspace");
    assert_eq!(written(&composer, cx), (" what's in [crash.log] ".to_owned(), 0..0), "the chip gone whole, the caret where it was");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [log.clone()], "its picture went with it");
    // (Not undone: the name would come back for a file that's gone.)
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(written(&composer, cx).0, " what's in [crash.log] ");

    // So does one at the end, by Backspace from after it.
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-down backspace backspace" } else { "ctrl-end backspace backspace" });
    assert_eq!(written(&composer, cx).0, " what's in ");
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));
}

/// Two files of one name: the second is named "(2)" by its box, in the words and as it goes, so
/// the agent can tell them apart; taking one off by its × takes its name out of the words.
#[gpui::test]
fn a_second_file_of_the_same_name_is_numbered_and_its_tile_takes_its_name_off(cx: &mut TestAppContext) {
    let (composer, cx) = open(cx);
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, second) = (one.path().join("notes.md"), two.path().join("notes.md"));
    std::fs::write(&first, b"# One").unwrap();
    std::fs::write(&second, b"# Two").unwrap();
    paste_files(&[first.clone()], cx);
    paste_files(&[second.clone()], cx);
    assert_eq!(written(&composer, cx).0, "[notes.md] [notes (2).md] ");
    assert_eq!(composer.read_with(cx, |composer, _| composer.reference(&second).map(str::to_owned)), Some("notes (2).md".to_owned()));
    composer.update(cx, |composer, cx| composer.detach(0, cx));
    cx.run_until_parked();
    assert_eq!(written(&composer, cx).0, "[notes (2).md] ", "the first one's name went with it");
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [second]);
}
