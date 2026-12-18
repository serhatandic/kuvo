//! Redact inside the vault before command output crosses a tool boundary.
use std::collections::HashSet;

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::Value;
use zeroize::Zeroizing;

use super::Secret;

const URI_COMPONENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(b'\x7f');

pub struct Hidden {
    pub item: String,
    pub value: Secret,
    /// Hidden only as written: a form already made from a value (a file's base64 or hex), not
    /// made into further forms.
    pub exact: bool,
}

impl Hidden {
    pub fn new(item: impl Into<String>, value: Secret) -> Self {
        Self { item: item.into(), value, exact: false }
    }

    /// A file's `bytes`: as its text, and as base64 and hex (the text's own forms don't cover a
    /// binary file).
    pub(super) fn file(item: &str, bytes: &[u8]) -> Vec<Self> {
        // (One that isn't text is hidden only as its bytes read, not made into text's forms.)
        let text = std::str::from_utf8(bytes).is_ok();
        let mut hidden = vec![Self { item: item.into(), value: Secret::new(String::from_utf8_lossy(bytes).into_owned()), exact: !text }];
        let encoded = Zeroizing::new(STANDARD.encode(bytes));
        for value in [encoded.to_string(), wrapped(&encoded, 76), wrapped(&encoded, 64), hex::encode(bytes)] {
            hidden.push(Self { item: item.into(), value: Secret::new(value), exact: true });
        }
        hidden
    }
}

/// The longest value made into all of its forms (a file's text past this is hidden as written
/// and as base64).
const MOST_EXPANDED: usize = 64 * 1024;

/// Every form of every value is found in one pass over the output; where two overlap, the
/// longest wins, so one value that contains another is hidden under the item it came from.
pub fn mask(text: String, hidden: &[Hidden]) -> String {
    // (Too many forms to search at once: nothing of the output is shown.)
    replaced(text, hidden, false, |item| format!("[vault: {item}]")).unwrap_or_else(|| "[vault: output hidden]".into())
}

/// What stands for a value in words shown to the person. It says no item's name (one can be
/// another item's value), and is shorter than any value the vault keeps, so it never is one.
const DOTS: &str = "•••";

/// The same, with every value as the same dots.
pub(super) fn dots(text: String, hidden: &[Hidden]) -> String {
    replaced(text, hidden, false, |_| DOTS.into()).unwrap_or_else(|| DOTS.into())
}

/// The same, on one line as the bell and notices show it: its tabs, line breaks and runs of
/// spaces as one space. A value is looked for again in that form, so one written with other
/// spacing (a tab for its space, a line break for its tab) doesn't show once it's on one line.
pub(super) fn dots_line(text: String, hidden: &[Hidden]) -> String {
    let line = squeezed(&dots(text, hidden));
    replaced(line, hidden, true, |_| DOTS.into()).unwrap_or_else(|| DOTS.into())
}

/// `text` with its tabs, line breaks and runs of spaces as one space, and none at either end.
pub(super) fn squeezed(text: &str) -> String {
    text.split([' ', '\t', '\r', '\n']).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `text` with each value as `show` says for its item; none where there are too many forms to
/// search. `squeeze`: each form looked for as `squeezed` makes it, in text already made so.
fn replaced(text: String, hidden: &[Hidden], squeeze: bool, show: impl Fn(&str) -> String) -> Option<String> {
    let mut forms = Vec::new();
    // (Squeezed, a form may be shorter than it is: it's measured once it's squeezed.)
    let room = if squeeze { usize::MAX } else { text.len() };
    for entry in hidden {
        if units(entry.value.expose()) < 4 {
            continue;
        }
        // (A form longer than the output can't be in it; a long value is hidden in the forms
        // that matter, not made into thousands of pieces.)
        if entry.exact || entry.value.expose().len() > MOST_EXPANDED {
            if entry.value.expose().len() <= room {
                forms.push((Zeroizing::new(entry.value.expose().to_owned()), entry.item.as_str()));
            }
            if !entry.exact {
                let encoded = Zeroizing::new(STANDARD.encode(entry.value.expose()));
                for form in [encoded.to_string(), wrapped(&encoded, 64), wrapped(&encoded, 76)] {
                    if form.len() <= room {
                        forms.push((Zeroizing::new(form), entry.item.as_str()));
                    }
                }
            }
            continue;
        }
        forms.extend(
            forms_of(entry.value.expose())
                .into_iter()
                .filter(|form| form.len() <= room)
                .map(|form| (form, entry.item.as_str())),
        );
    }
    if squeeze {
        // (Every form, not only the value: wrapped base64 and a note's lines have breaks too.)
        forms = forms
            .into_iter()
            .map(|(form, item)| (Zeroizing::new(squeezed(&form)), item))
            .filter(|(form, _)| units(form) >= 4 && form.len() <= text.len())
            .collect();
    }
    if forms.is_empty() {
        return Some(text);
    }
    let text = Zeroizing::new(text);
    // (Never the DFA it would choose for a few forms: building that takes the square of a long value
    // that repeats itself, so a big file could hold its command for minutes.)
    let finder = AhoCorasick::builder()
        .kind(Some(AhoCorasickKind::ContiguousNFA))
        .match_kind(MatchKind::LeftmostLongest)
        .build(forms.iter().map(|(form, _)| form.as_bytes()))
        .ok()?;
    let mut shown = String::with_capacity(text.len());
    finder.replace_all_with(&text, &mut shown, |found, _, shown| {
        shown.push_str(&show(forms[found.pattern().as_usize()].1));
        true
    });
    Some(shown)
}

fn forms_of(secret: &str) -> Vec<Zeroizing<String>> {
    let mut line = Zeroizing::new(secret.to_owned());
    line.push('\n');
    let hex = Zeroizing::new(hex::encode(secret));
    let mut forms = vec![
        Zeroizing::new(secret.to_owned()),
        Zeroizing::new(STANDARD.encode(secret)),
        Zeroizing::new(STANDARD_NO_PAD.encode(secret)),
        Zeroizing::new(URL_SAFE_NO_PAD.encode(secret)),
        Zeroizing::new(STANDARD.encode(line.as_bytes())),
        Zeroizing::new(STANDARD_NO_PAD.encode(line.as_bytes())),
        Zeroizing::new(hex.to_string()),
        Zeroizing::new(hex.to_uppercase()),
        Zeroizing::new(utf8_percent_encode(secret, URI_COMPONENT).to_string()),
        json_string(secret),
    ];
    // `base64` on Linux and `openssl base64` wrap their lines at 76 and 64 columns, also when
    // `echo` gave them the value with its line break.
    for source in [secret.as_bytes(), line.as_bytes()] {
        let encoded = Zeroizing::new(STANDARD.encode(source));
        for size in [64, 76] {
            if encoded.len() > size {
                forms.push(Zeroizing::new(wrapped(&encoded, size)));
            }
        }
    }
    forms.retain(|text| units(text) >= 4);
    let mut add = |part: &str| {
        if units(part) >= 8 {
            forms.push(Zeroizing::new(part.to_owned()));
            forms.push(json_string(part));
        }
    };
    if secret.contains(['\r', '\n']) {
        for line in secret.split('\n') {
            add(line.trim());
        }
    }
    if hex.len() > 60 {
        for chunk in hex.as_bytes().chunks(60) {
            add(std::str::from_utf8(chunk).expect("hex is ASCII"));
        }
    }
    if let Ok(value) = serde_json::from_str::<Value>(secret) {
        hide_strings(value, &mut add);
    }
    // Preserve first appearance when two forms of a value are the same.
    let mut seen = HashSet::new();
    let indices: Vec<_> = forms
        .iter()
        .enumerate()
        .filter_map(|(index, form)| seen.insert(form.as_str()).then_some(index))
        .collect();
    let mut forms: Vec<_> = forms.into_iter().map(Some).collect();
    indices
        .into_iter()
        .filter_map(|index| forms[index].take())
        .collect()
}

fn hide_strings(value: Value, found: &mut impl FnMut(&str)) {
    match value {
        Value::String(text) => found(&Zeroizing::new(text)),
        Value::Array(values) => {
            for value in values {
                hide_strings(value, found);
            }
        }
        Value::Object(values) => {
            for value in values.into_values() {
                hide_strings(value, found);
            }
        }
        _ => {}
    }
}

/// Base64 text in lines of `size` columns.
fn wrapped(encoded: &str, size: usize) -> String {
    encoded
        .as_bytes()
        .chunks(size)
        .map(|chunk| std::str::from_utf8(chunk).expect("base64 is ASCII"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn json_string(text: &str) -> Zeroizing<String> {
    let mut encoded = Zeroizing::new(serde_json::to_string(text).expect("strings serialize"));
    encoded.pop();
    encoded.remove(0);
    encoded
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #5655: `base64` on Linux wraps at 76 columns (`openssl base64` at 64): a key or note
    /// printed that way is hidden too, as a file's always was.
    #[test]
    fn a_value_printed_as_wrapped_base64_is_hidden() {
        let note = "first line\nsays \"quoted\" and ünïcode 日本, a test-only note long enough to wrap";
        let hidden = [Hidden::new("Notes", Secret::new(note.into()))];
        // (`printf %s "$NOTE" | base64`, and `echo "$NOTE" | base64` with its line break.)
        for printed in [note.to_owned(), format!("{note}\n")] {
            let encoded = STANDARD.encode(printed);
            for size in [64, 76] {
                let shown = mask(format!("before\n{}\nafter", wrapped(&encoded, size)), &hidden);
                assert_eq!(shown, "before\n[vault: Notes]\nafter");
            }
        }
    }

    /// A long value (a big file's text) is still hidden as written and as base64, without being
    /// made into every form.
    #[test]
    fn a_long_value_is_hidden_as_written_and_as_base64() {
        let long: String = (0..MOST_EXPANDED + 10).map(|n| char::from(b'a' + (n % 26) as u8)).collect();
        let hidden = [Hidden::new("Big file", Secret::new(long.clone()))];
        let encoded = STANDARD.encode(&long);
        for printed in [long.clone(), encoded.clone(), wrapped(&encoded, 76)] {
            assert_eq!(mask(format!("<{printed}>"), &hidden), "<[vault: Big file]>");
        }
        assert_eq!(mask("short output".into(), &hidden), "short output");
    }

    /// A value inside another is hidden under the longer one's item, and a form made from a
    /// file is hidden as written.
    #[test]
    fn the_longest_value_wins_and_exact_forms_hide_as_written() {
        let hidden = [
            Hidden::new("Short", Secret::new("abcd1234".into())),
            Hidden::new("Long", Secret::new("xx-abcd1234-yy".into())),
            Hidden { item: "File".into(), value: Secret::new("deadbeefcafe".into()), exact: true },
        ];
        let shown = mask("a xx-abcd1234-yy b abcd1234 c deadbeefcafe d".into(), &hidden);
        assert_eq!(shown, "a [vault: Long] b [vault: Short] c [vault: File] d");
    }
}
