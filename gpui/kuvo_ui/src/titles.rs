//! One capitals rule for the data states' titles: an [`crate::Empty`] or a [`crate::CouldntLoad`]
//! filling a view or its room (`.whole()`, `.fill()`, `.quiet()`) says its words as a title, in
//! Title Case with no full stop, as every heading of Settings does ("Archived Sessions"). Every
//! other form's words, and every `.then(…)`, are a sentence.
//!
//! The test reads every file of the app and its gallery (`gpui/kuvo/src`, `gpui/kuvo_ui/src` and
//! `gpui/gallery/src`) and checks each such title written there. Words the box sends (not written in the app) aren't seen here.

use std::path::{Path, PathBuf};

/// Words a title keeps small unless first or last.
const SMALL: &[&str] = &["a", "an", "and", "as", "at", "but", "by", "for", "from", "in", "into", "nor", "of", "on", "or", "the", "to", "with"];

/// Whether `title` is in Title Case with no full stop. What's quoted (“…”) or filled in (`{…}`) is
/// someone else's words, and isn't checked.
fn is_title(title: &str) -> Result<(), String> {
    let trimmed = title.trim();
    if trimmed.ends_with('.') {
        return Err("a title has no full stop".into());
    }
    let mut plain = String::new();
    let (mut quoted, mut filled) = (0, 0);
    for ch in trimmed.chars() {
        match ch {
            '“' => quoted += 1,
            '”' => quoted -= 1,
            '{' => filled += 1,
            '}' => filled -= 1,
            _ if quoted > 0 || filled > 0 => {}
            _ => plain.push(ch),
        }
        if quoted == 0 && filled == 0 && matches!(ch, '”' | '}') {
            plain.push_str(" X ");
        }
    }
    let words: Vec<&str> = plain.split_whitespace().filter(|w| w.chars().any(char::is_alphabetic)).collect();
    for (ix, word) in words.iter().enumerate() {
        let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
        let Some(first) = bare.chars().next() else { continue };
        // (A name is kept as it's written: a computer's, "studio-mini".)
        if bare.contains(|c: char| c == '-' || c.is_ascii_digit()) {
            continue;
        }
        let edge = ix == 0 || ix + 1 == words.len();
        let small = SMALL.contains(&bare.to_lowercase().as_str());
        if first.is_lowercase() && (edge || !small) {
            return Err(format!("“{bare}” takes a capital"));
        }
        if !edge && small && first.is_uppercase() && bare.chars().skip(1).all(char::is_lowercase) {
            return Err(format!("“{bare}” stays small inside a title"));
        }
    }
    Ok(())
}

/// The first string literal of `call` (its words), and whether it's `format!`ed.
fn literal(call: &str) -> Option<&str> {
    let open = call.find('"')?;
    let rest = &call[open + 1..];
    let mut end = None;
    let mut escaped = false;
    for (at, ch) in rest.char_indices() {
        match ch {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => {
                end = Some(at);
                break;
            }
            _ => escaped = false,
        }
    }
    Some(&rest[..end?])
}

/// The second argument of a `::new(id, words)` call starting at `call`.
pub(crate) fn words_argument(call: &str) -> Option<&str> {
    let mut depth = 0;
    let mut in_string = false;
    let mut start = None;
    for (at, ch) in call.char_indices() {
        if in_string {
            if ch == '"' && !call[..at].ends_with('\\') {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return start.map(|s| &call[s..at]);
                }
            }
            ',' if depth == 1 && start.is_none() => start = Some(at + 1),
            _ => {}
        }
    }
    None
}

pub(crate) fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|error| panic!("reading {}: {error}", dir.display())) {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Every title written in `source` that breaks the rule, as `line: words: why`.
fn scan_source(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for piece in ["Empty::new(", "CouldntLoad::new("] {
        let mut from = 0;
        while let Some(at) = source[from..].find(piece).map(|at| at + from) {
            from = at + piece.len();
            let call = &source[at + piece.len() - 1..];
            // The statement it's in: up to where it's drawn, or its end.
            let end = ["into_any_element()", ";\n", "})\n"].iter().filter_map(|stop| call.find(stop)).min().unwrap_or(call.len());
            let chain = &call[..end];
            if !(chain.contains(".whole()") || chain.contains(".fill()") || chain.contains(".quiet()")) {
                continue;
            }
            let Some(words) = words_argument(call).map(str::trim) else { continue };
            if !(words.starts_with('"') || words.starts_with("format!(")) {
                continue;
            }
            let Some(title) = literal(words) else { continue };
            if let Err(why) = is_title(title) {
                let line = source[..at].lines().count();
                found.push(format!("{line}: {title}: {why}"));
            }
        }
    }
    found
}

#[test]
fn data_state_titles_take_title_case() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut paths = Vec::new();
    for dir in ["kuvo/src", "kuvo_ui/src", "gallery/src"] {
        files(&root.join(dir), &mut paths);
    }
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(&root).expect("under the root").to_string_lossy().replace('\\', "/");
        if relative == "kuvo_ui/src/titles.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("a source file");
        found.extend(scan_source(&source).into_iter().map(|said| format!("{relative}:{said}")));
    }
    assert!(found.is_empty(), "{} titles break the capitals rule (`kuvo_ui/src/titles.rs`):\n{}", found.len(), found.join("\n"));
}

#[test]
fn the_rule_reads_titles_and_finds_them_in_source() {
    for good in ["Nothing in the Library Yet", "Couldn’t Read the Branches", "No Changes", "Nothing Matches “{words}”", "Not a Git Repository", "Couldn’t Load the Library", "Too Big to Show Here", "Can’t Reach studio-mini"] {
        assert_eq!(is_title(good), Ok(()), "{good}");
    }
    for bad in ["Nothing in the Library yet", "Nothing here yet", "Couldn’t Read The Branches", "No Changes.", "plans couldn’t be read"] {
        assert!(is_title(bad).is_err(), "{bad}");
    }
    let source = "let a = Empty::new(\"x\", \"Nothing here yet\").quiet().into_any_element();\nlet b = Empty::new(\"y\", \"No sessions yet.\").dense().into_any_element();\nlet c = CouldntLoad::new(\"z\", format!(\"Couldn’t load {what}\"))\n    .then(why)\n    .whole()\n    .into_any_element();\n";
    let found = scan_source(source);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("Nothing here yet") && found[1].contains("Couldn’t load"), "{found:?}");
}
