//! The mark a bot begins a message with that is for the person, `[for you]`: without it, what it
//! writes in a turn they didn't start stays out of its chat (`bot_turns`). One from before began a
//! message that held nothing for them with `[note]`. The marks stay in the bot's own words, as its
//! agent keeps them; nobody is shown them, not even as they're being written.

use std::borrow::Cow;

use serde_json::{Value, json};

const FOR_YOU: &str = "[for you]";
/// COMPAT(2027-03-25): The mark of bots from before `[for you]`, in what they wrote then.
/// Goes when nobody reads chats from before it.
const NOTE: &str = "[note]";
/// What may stand around a mark: bold, italics or code.
const AROUND: &[&str] = &["**", "__", "*", "_", "`", ""];

/// Whether a conversation (its header) is a bot's own.
pub fn is_bot(session: &Value) -> bool {
    let marked = match &session["metadata"]["kuvo"]["bot"] {
        Value::Null | Value::Bool(false) => false,
        Value::String(id) => !id.is_empty(),
        Value::Number(number) => number.as_f64() != Some(0.0),
        _ => true,
    };
    let directory = session["location"]["directory"].as_str().unwrap_or_default();
    marked
        || format!("{directory}/")
            .split("/bots/bot_")
            .nth(1)
            .is_some_and(|rest| rest.contains('/'))
}

/// A bot's words without their marks.
#[derive(Debug, PartialEq)]
pub struct Read<'a> {
    pub text: Cow<'a, str>,
    /// They began as a note.
    pub noted: bool,
    /// Where what's for the person begins in `text`, if any of it is marked so.
    pub meant: Option<usize>,
}

/// `text` as it's read, its marks out of it: one at its start, or `[for you]` at a line's.
pub fn read_words(text: &str) -> Read<'_> {
    let (first, noted) = match after(text.trim_start(), NOTE) {
        Some(rest) => (rest, true),
        None => (Cow::Borrowed(text), false),
    };
    match without_for_you(&first) {
        Some((shown, meant)) => Read { text: Cow::Owned(shown), noted, meant: Some(meant) },
        None => Read { text: first, noted, meant: None },
    }
}

/// `text` without each `[for you]` that begins a line, and where what follows the first begins.
fn without_for_you(text: &str) -> Option<(String, usize)> {
    let starts = [0].into_iter().chain(text.match_indices('\n').map(|(at, _)| at + 1));
    let (at, said) = starts.into_iter().find_map(|at| Some((at, after(text[at..].trim_start_matches([' ', '\t']), FOR_YOU)?)))?;
    // (Nothing said before it: it begins there.)
    let before = if text[..at].trim().is_empty() { "" } else { &text[..at] };
    let said = without_for_you(&said).map_or(said.into_owned(), |(said, _)| said);
    Some((format!("{before}{said}"), before.len()))
}

/// What follows `mark` where `line` begins with it.
fn after<'a>(line: &'a str, mark: &str) -> Option<Cow<'a, str>> {
    AROUND.iter().find_map(|around| {
        let rest = line.strip_prefix(around)?;
        let (found, rest) = rest.split_at_checked(mark.len())?;
        if !found.eq_ignore_ascii_case(mark) {
            return None;
        }
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        // ("**[for you]** All good" and "**[for you] All good**", which stays bold.)
        let (rest, open) = match rest.strip_prefix(around) {
            Some(rest) => (rest.strip_prefix(':').unwrap_or(rest), ""),
            None => (rest, *around),
        };
        let rest = rest.trim_start();
        Some(if open.is_empty() || rest.is_empty() { Cow::Borrowed(rest) } else { Cow::Owned(format!("{open}{rest}")) })
    })
}

/// What's shown of `text` while more of it may come: nothing of a line while its start may still
/// become a mark. As it grows, what's shown only grows.
pub fn so_far(text: &str) -> Cow<'_, str> {
    let line = text.rfind('\n').map_or(0, |at| at + 1);
    let first = text[..line].trim().is_empty();
    let start = text[line..].trim_start();
    let begins = |mark: &str, around: &str| {
        let whole = format!("{around}{mark}");
        // (Until what follows the mark says whether the emphasis around it ends there.)
        let closing = [format!("{whole}{around}"), format!("{whole}:{around}")];
        let head = |of: &str| of.get(..start.len()).is_some_and(|head| head.eq_ignore_ascii_case(start));
        head(&whole) || closing.iter().any(|closing| head(closing))
    };
    let may = AROUND.iter().any(|around| begins(FOR_YOU, around) || first && begins(NOTE, around));
    match read_words(if may { &text[..line] } else { text }).text {
        // (Its line's end shows with what comes after it.)
        Cow::Borrowed(shown) => Cow::Borrowed(shown.trim_end_matches('\n')),
        Cow::Owned(shown) => Cow::Owned(shown.trim_end_matches('\n').to_owned()),
    }
}

/// Takes the marks off a bot's rows, and says which parts of each began as a note
/// (`metadata.kuvo.noted`) and which hold something for the person, from where in it
/// (`metadata.kuvo.meant`: `[part, from]`). Rows already read so stay as they are.
pub fn read(rows: &mut [Value]) {
    for row in rows.iter_mut().filter(|row| row["type"] == "assistant") {
        let open = row["time"]["completed"].is_null() && row["finish"].is_null() && row["error"].is_null();
        let (mut noted, mut meant) = (Vec::new(), Vec::new());
        let Some(parts) = row["content"].as_array_mut() else { continue };
        let last = parts.len().saturating_sub(1);
        for (at, part) in parts.iter_mut().enumerate().filter(|(_, part)| part["type"] == "text") {
            let Some(text) = part["text"].as_str() else { continue };
            let words = read_words(text);
            if words.noted {
                noted.push(at);
            }
            if let Some(from) = words.meant {
                meant.push((at, from));
            }
            let shown = if open && at == last { so_far(text) } else { words.text };
            if shown != text {
                part["text"] = json!(shown.into_owned());
            }
        }
        for (mark, parts) in [("noted", json!(noted)), ("meant", json!(meant))] {
            if parts.as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            for (at, key) in [(None, "metadata"), (Some("metadata"), "kuvo")] {
                let within = match at {
                    Some(at) => &mut row[at],
                    None => &mut *row,
                };
                if !within[key].is_object() {
                    within[key] = json!({});
                }
            }
            row["metadata"]["kuvo"][mark] = parts;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_goes_however_its_written() {
        for mark in [NOTE, FOR_YOU] {
            for (written, shown) in [
                ("[mark] All quiet.", "All quiet."),
                ("[mark]\n\n- One\n- Two", "- One\n- Two"),
                ("\n[MARK]: All quiet.", "All quiet."),
                ("**[mark]** All quiet.", "All quiet."),
                ("**[mark]:** All quiet.", "All quiet."),
                ("**[mark]**: All quiet.", "All quiet."),
                ("**[mark] All** quiet.", "**All** quiet."),
                ("`[mark]` All quiet.", "All quiet."),
                ("[mark]", ""),
                ("**[mark]**\n", ""),
            ] {
                let written = written.replace("[mark]", mark).replace("[MARK]", &mark.to_uppercase());
                let read = read_words(&written);
                assert_eq!((&*read.text, read.noted, read.meant), (shown, mark == NOTE, (mark == FOR_YOU).then_some(0)), "{written:?}");
            }
        }
        for kept in ["All quiet.", "[notes] kept", "A [note] inside, [for you] too", "[no", "**Bold** start", "* [for you] in a list", "Done.\n\n[note] later", ""] {
            assert_eq!(read_words(kept), Read { text: kept.into(), noted: false, meant: None }, "{kept:?}");
        }
    }

    #[test]
    fn whats_for_the_person_may_come_after_words_of_its_own() {
        for (written, shown, from) in [
            ("Checked CI.\n\n[for you] It's red.", "Checked CI.\n\nIt's red.", "It's red."),
            ("Checked CI.\n**[for you]**\nIt's red.\n\n[for you] So is main.", "Checked CI.\nIt's red.\n\nSo is main.", "It's red.\n\nSo is main."),
            ("[note] Checked CI.\n[for you] It's red.", "Checked CI.\nIt's red.", "It's red."),
        ] {
            let read = read_words(written);
            assert_eq!((&*read.text, read.meant.map(|at| &read.text[at..])), (shown, Some(from)), "{written:?}");
        }
    }

    #[test]
    fn no_part_of_a_mark_shows_as_its_written() {
        for written in [
            "[note] All quiet.", "**[note]** All quiet.", "**[for you]:** All quiet.", "**[for you] All** quiet.",
            "__[for you]__\n\nAll quiet.", "`[for you]` All quiet.", "[FOR YOU]\nAll quiet.", "Checked CI.\n\n**[for you]** It's red.\n- One",
            "[no] is not it", "**Bold** start", "*i* and [note]", "[note", "Plain words.", "[link](https://example.org)", "Two\n\nparts\n- one\n* two\n",
        ] {
            let mut before = String::new();
            for (at, _) in written.char_indices().chain([(written.len(), ' ')]) {
                let now = so_far(&written[..at]).into_owned();
                assert!(now.starts_with(&before), "{written:?}: {before:?}, then {now:?}");
                if read_words(written).meant.is_some() {
                    assert!(!now.contains(['[', ']', '`']), "{written:?} showed {now:?}");
                }
                before = now;
            }
            let whole = read_words(written).text.into_owned();
            assert_eq!(before, if written == "[note" { "" } else { whole.trim_end_matches('\n') }, "{written:?}");
        }
    }

    #[test]
    fn rows_say_which_parts_were_marked() {
        let mut rows = vec![
            json!({"type":"assistant","time":{"completed":2},"content":[{"type":"text","text":"[no"},{"type":"tool"},{"type":"text","text":"[note] Done."}]}),
            json!({"type":"assistant","time":{"created":1},"content":[{"type":"text","text":"[no"}]}),
            json!({"type":"user","text":"[for you] mine"}),
            json!({"type":"assistant","time":{"completed":2},"content":[{"type":"text","text":"Checked.\n[for you] It's red."}]}),
        ];
        read(&mut rows);
        assert_eq!(rows[0]["content"][0]["text"], "[no");
        assert_eq!(rows[0]["content"][2]["text"], "Done.");
        assert_eq!(rows[0]["metadata"]["kuvo"], json!({"noted":[2]}));
        assert_eq!(rows[1]["content"][0]["text"], "");
        assert_eq!(rows[2]["text"], "[for you] mine");
        assert_eq!(rows[3]["content"][0]["text"], "Checked.\nIt's red.");
        assert_eq!(rows[3]["metadata"]["kuvo"], json!({"meant":[[0,9]]}));
        let once = rows.clone();
        read(&mut rows);
        assert_eq!(rows, once);
    }
}
