//! A bot's note (#6628): it begins its last message with `[note]` where it holds nothing for the
//! person, so it stays one quiet line. The mark stays in the bot's own words, as its agent keeps
//! them; nobody is shown it, not even as it's being written.

use std::borrow::Cow;

use serde_json::{Value, json};

const MARK: &str = "[note]";
/// What may stand around the mark: bold, italics or code.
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

/// `text` without the mark it begins with; none where it has none.
pub fn unmarked(text: &str) -> Option<Cow<'_, str>> {
    let start = text.trim_start();
    AROUND.iter().find_map(|around| {
        let rest = start.strip_prefix(around)?;
        let (mark, rest) = rest.split_at_checked(MARK.len())?;
        if !mark.eq_ignore_ascii_case(MARK) {
            return None;
        }
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        // ("**[note]** All good" and "**[note] All good**", which stays bold.)
        let (rest, open) = match rest.strip_prefix(around) {
            Some(rest) => (rest.strip_prefix(':').unwrap_or(rest), ""),
            None => (rest, *around),
        };
        let rest = rest.trim_start();
        Some(if open.is_empty() || rest.is_empty() { Cow::Borrowed(rest) } else { Cow::Owned(format!("{open}{rest}")) })
    })
}

/// What's shown of `text` while more of it may come: nothing while its start may still become the
/// mark. As it grows, what's shown only grows.
pub fn so_far(text: &str) -> Cow<'_, str> {
    let start = text.trim_start();
    let begins = |around: &&str| {
        let whole = format!("{around}{MARK}");
        // (Until what follows the mark says whether the emphasis around it ends there.)
        let closing = [format!("{whole}{around}"), format!("{whole}:{around}")];
        let head = |of: &str| of.get(..start.len()).is_some_and(|head| head.eq_ignore_ascii_case(start));
        head(&whole) || closing.iter().any(|closing| head(closing))
    };
    if AROUND.iter().any(|around| begins(&around)) {
        return Cow::Borrowed("");
    }
    unmarked(text).unwrap_or(Cow::Borrowed(text))
}

/// Takes the mark off a bot's rows, and says which parts of each began with it
/// (`metadata.kuvo.noted`). Rows already read so stay as they are.
pub fn read(rows: &mut [Value]) {
    for row in rows.iter_mut().filter(|row| row["type"] == "assistant") {
        let open = row["time"]["completed"].is_null() && row["finish"].is_null() && row["error"].is_null();
        let mut noted = Vec::new();
        let Some(parts) = row["content"].as_array_mut() else { continue };
        let last = parts.len().saturating_sub(1);
        for (at, part) in parts.iter_mut().enumerate().filter(|(_, part)| part["type"] == "text") {
            let Some(text) = part["text"].as_str() else { continue };
            let marked = unmarked(text);
            let shown = if open && at == last { Some(so_far(text)) } else { marked.clone() };
            if marked.is_some() {
                noted.push(at);
            }
            let Some(shown) = shown.filter(|shown| *shown != text).map(Cow::into_owned) else { continue };
            part["text"] = json!(shown);
        }
        if noted.is_empty() {
            continue;
        }
        if !row["metadata"].is_object() {
            row["metadata"] = json!({});
        }
        if !row["metadata"]["kuvo"].is_object() {
            row["metadata"]["kuvo"] = json!({});
        }
        row["metadata"]["kuvo"]["noted"] = json!(noted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_goes_however_its_written() {
        for (written, shown) in [
            ("[note] All quiet.", "All quiet."),
            ("[note]\n\n- One\n- Two", "- One\n- Two"),
            ("\n[Note]: All quiet.", "All quiet."),
            ("**[note]** All quiet.", "All quiet."),
            ("**[note]:** All quiet.", "All quiet."),
            ("**[note]**: All quiet.", "All quiet."),
            ("**[note] All** quiet.", "**All** quiet."),
            ("`[note]` All quiet.", "All quiet."),
            ("[note]", ""),
            ("**[note]**\n", ""),
        ] {
            assert_eq!(unmarked(written).as_deref(), Some(shown), "{written:?}");
        }
        for kept in ["All quiet.", "[notes] kept", "A [note] inside", "[no", "**Bold** start", "* [note] in a list", ""] {
            assert_eq!(unmarked(kept), None, "{kept:?}");
        }
    }

    #[test]
    fn no_part_of_the_mark_shows_as_its_written() {
        for written in [
            "[note] All quiet.", "**[note]** All quiet.", "**[note]:** All quiet.", "**[note] All** quiet.",
            "__[note]__\n\nAll quiet.", "`[note]` All quiet.", "[NOTE]\nAll quiet.",
            "[no] is not it", "**Bold** start", "*i* and [note]", "[note", "Plain words.", "[link](https://example.org)",
        ] {
            let mut before = String::new();
            for (at, _) in written.char_indices().chain([(written.len(), ' ')]) {
                let now = so_far(&written[..at]).into_owned();
                assert!(now.starts_with(&before), "{written:?}: {before:?}, then {now:?}");
                if unmarked(written).is_some() {
                    assert!(!now.contains(['[', ']', '`']) && !["n", "no", "not", "note"].contains(&now.as_str()), "{written:?} showed {now:?}");
                }
                before = now;
            }
            assert_eq!(before, unmarked(written).unwrap_or(if written == "[note" { "" } else { written }.into()), "{written:?}");
        }
    }

    #[test]
    fn rows_say_which_parts_were_notes() {
        let mut rows = vec![
            json!({"type":"assistant","time":{"completed":2},"content":[{"type":"text","text":"[no"},{"type":"tool"},{"type":"text","text":"[note] Done."}]}),
            json!({"type":"assistant","time":{"created":1},"content":[{"type":"text","text":"[no"}]}),
            json!({"type":"user","text":"[note] mine"}),
        ];
        read(&mut rows);
        assert_eq!(rows[0]["content"][0]["text"], "[no");
        assert_eq!(rows[0]["content"][2]["text"], "Done.");
        assert_eq!(rows[0]["metadata"]["kuvo"]["noted"], json!([2]));
        assert_eq!(rows[1]["content"][0]["text"], "");
        assert_eq!(rows[2]["text"], "[note] mine");
        let once = rows.clone();
        read(&mut rows);
        assert_eq!(rows, once);
    }
}
