//! Two rules about words, read from the source of the app and its gallery (`gpui/kuvo/src`,
//! `gpui/kuvo_ui/src` and `gpui/gallery/src`):
//!
//! - every dialog has a title, from the moment it opens: none is made with empty words. And it has
//!   one way to close it: only [`BESIDE`] keep an × beside their buttons, until they're gone;
//! - when something will be over is said as a time, or by saying it goes on by itself: never "in a
//!   while".

use std::path::Path;

use crate::titles::{files, words_argument};

/// Who may keep an × beside its buttons: Marketplace's sheets, until its pages take their place.
/// This list only gets shorter.
const BESIDE: &[&str] = &["kuvo/src/marketplace.rs", "kuvo/src/marketplace/skill_editor.rs", "kuvo/src/marketplace/skill_import.rs"];

/// The line `at` is on, from 1.
fn line(source: &str, at: usize) -> usize {
    source[..at].matches('\n').count() + 1
}

/// What of `source` breaks the rules, as `line: why`.
fn scan(source: &str, may_keep_close: bool) -> Vec<String> {
    let mut found = Vec::new();
    for (at, call) in source.match_indices("Modal::new(") {
        let title = words_argument(&source[at + "Modal::new".len()..]).map(str::trim);
        if title.is_none_or(|title| title.is_empty() || ["\"\"", "String::new()", "SharedString::default()", "String::default()"].iter().any(|empty| title.starts_with(empty))) {
            found.push(format!("{}: {call}…) has no title", line(source, at)));
        }
    }
    if !may_keep_close {
        found.extend(source.match_indices(".close_beside_buttons()").map(|(at, _)| format!("{}: a dialog with buttons is closed by its Cancel, not by an × too", line(source, at))));
    }
    for (ix, text) in source.lines().enumerate() {
        // (Said to someone: not in a comment, and in a string.)
        let code = text.trim_start();
        if !code.starts_with("//") && code.contains('"') && code.to_lowercase().contains("in a while") {
            found.push(format!("{}: “in a while” says no time", ix + 1));
        }
    }
    found
}

#[test]
fn every_dialog_has_a_title_and_one_way_out_and_no_wait_is_in_a_while() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut paths = Vec::new();
    for dir in ["kuvo/src", "kuvo_ui/src", "gallery/src"] {
        files(&root.join(dir), &mut paths);
    }
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(&root).expect("under the root").to_string_lossy().replace('\\', "/");
        if relative == "kuvo_ui/src/dialog_titles.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("a source file");
        found.extend(scan(&source, BESIDE.contains(&relative.as_str())).into_iter().map(|said| format!("{relative}:{said}")));
    }
    assert!(found.is_empty(), "{} places break the rules of `kuvo_ui/src/dialog_titles.rs`:\n{}", found.len(), found.join("\n"));
}

#[test]
fn the_rules_find_what_breaks_them() {
    let bad = "let a = Modal::new(\"a\")\n    .bars();\nlet b = Modal::new(\"b\", \"\");\nlet c = Modal::new(\"c\", String::new());\nlet d = Modal::new(\"d\", \"Named\").close_beside_buttons();\nlet e = \"Try again in a while.\";\n";
    let found = scan(bad, false);
    assert_eq!(found.iter().map(|said| said.split(':').next().unwrap()).collect::<Vec<_>>(), ["1", "3", "4", "5", "6"], "{found:?}");
    let good = "// Asked again in a while.\nlet a = Modal::new(\"a\", \"Named\");\nlet b = Modal::new(format!(\"b-{}\", id(1, 2)), title);\n";
    assert_eq!(scan(good, false), Vec::<String>::new());
}
