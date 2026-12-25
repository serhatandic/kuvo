//! The cards the box's own notes in a conversation are drawn as: a lead's sessions' news (one card
//! a session, `kuvo.news`) and a wake-up's (`kuvo.wake`, its summary and the note it opens to).

use regex::Regex;
use serde_json::{Value, json};

const WAKE_OPENING: &str = "[Wake-up] ";
const ENDED: &str = "(It ended without a reply.)";
const SUMMARY_MOST: usize = 300;

pub(super) struct Notes {
    /// `[Session finished] "Title" in place (address ses_1)`: each session's news opens so.
    header: Regex,
    serving: Regex,
    background: Regex,
}

impl Notes {
    pub(super) fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            header: Regex::new(r#"(?m)^\[Session ([a-z ]+)\] "(.*?)"[^"\n]*?\(address ([^)\s]+)\)"#)?,
            serving: Regex::new(r"\n?\(Still (?:serving|running): [^\n]*\)\s*$")?,
            background: Regex::new(
                r"\n?\(Still running in the background: [\s\S]+\. It may write again once that ends\.\)\s*$",
            )?,
        })
    }

    /// `row`, a user message, with its card where it's one of the box's notes that has one.
    pub(super) fn fill(&self, row: &mut Value) {
        let Some(text) = row["text"].as_str() else {
            return;
        };
        let card = if from_its_sessions(text, &row["metadata"]) {
            self.news(text).map(|news| ("news", Value::Array(news)))
        } else {
            text.strip_prefix(WAKE_OPENING).map(|note| {
                let note = kuvo_store::bot_words::as_set(note);
                let note = note.trim();
                let given = row["metadata"]["kuvo"]["wake"]["summary"].as_str();
                let mut wake = row["metadata"]["kuvo"]["wake"].as_object().cloned().unwrap_or_default();
                wake.insert("summary".into(), wake_summary(note, given).into());
                wake.insert("note".into(), note.into());
                ("wake", Value::Object(wake))
            })
        };
        let Some((key, card)) = card else {
            return;
        };
        if !row["metadata"].is_object() {
            row["metadata"] = json!({});
        }
        if !row["metadata"]["kuvo"].is_object() {
            row["metadata"]["kuvo"] = json!({});
        }
        row["metadata"]["kuvo"][key] = card;
    }

    /// Older group messages had only a title. The posted rows of the very same turn
    /// identify its group, unlike a lookup by title (groups may have been renamed or reused).
    pub(super) async fn recover_group(&self, engine: &crate::Engine, session: &str, row: &mut Value) {
        if !row["text"].as_str().is_some_and(|text| text.starts_with("[Group chat \"")) {
            return;
        }
        let Some(_) = row["metadata"]["kuvo"]["news"].as_array().and_then(|cards| {
            (cards.len() == 1 && cards[0]["group"].is_null() && cards[0]["title"].is_string()).then(|| &cards[0])
        }) else { return; };
        // A resumed turn's owner had the exact prompt and group id.
        if let Some(group) = row["metadata"]["kuvo"]["groupCard"].as_str().filter(|id| group_id(id)) {
            row["metadata"]["kuvo"]["news"][0]["group"] = json!(group);
            return;
        }
        let Some(mut after) = row["id"].as_str().map(str::to_owned) else { return; };
        let Some(source) = engine.agent_source() else { return; };
        let mut group: Option<String> = None;
        'turn: loop {
            let Ok(rows) = source.after(session, &after, 200).await else { return; };
            for row in &rows {
                if matches!(row["type"].as_str(), Some("user" | "idle")) { break 'turn; }
                if row["type"] == "assistant" {
                    if let Some(id) = row["metadata"]["kuvo"]["posted"]["group"].as_str() {
                        if group.as_deref().is_some_and(|prior| prior != id) { return; }
                        group = Some(id.to_owned());
                    }
                }
            }
            if rows.len() < 200 { break; }
            let Some(next) = rows.last().and_then(|row| row["id"].as_str()) else { return; };
            if next == after { return; }
            after = next.to_owned();
        }
        if let Some(group) = group {
            // This is an id of a recorded group, not a title guessed from the conversation.
            if group_id(&group) {
                row["metadata"]["kuvo"]["news"][0]["group"] = json!(group);
            }
        }
    }

    /// Each session's news in a note to a lead, in order; none where it tells of none in words
    /// this box reads (a client shows such a note's text whole).
    fn news(&self, text: &str) -> Option<Vec<Value>> {
        let found: Vec<_> = self.header.captures_iter(text).collect();
        if found.is_empty() {
            return None;
        }
        let ends = found.iter().skip(1).map(|next| next.get(0).map_or(text.len(), |at| at.start())).chain([text.len()]);
        Some(
            found
                .iter()
                .zip(ends)
                .filter_map(|(header, end)| {
                    let rest = text[header.get(0)?.end()..end].trim();
                    let title = header.get(2).map_or("", |title| title.as_str());
                    let title = if title.is_empty() { "New Session" } else { title };
                    let (status, said) = self.said(&header[1], rest)?;
                    Some(json!({ "session": &header[3], "title": title, "status": status, "said": said }))
                })
                .collect(),
        )
    }

    /// What happened, in a word or two, and what it said, by its kind; none for a kind not shown.
    fn said(&self, kind: &str, rest: &str) -> Option<(&'static str, String)> {
        Some(match kind {
            "finished" => {
                // `, after 3 min:` then its reply on the lines after, and what it left serving.
                let said = match rest.find(":\n") {
                    Some(at) => &rest[at + 2..],
                    None => rest.strip_prefix(':').unwrap_or(""),
                };
                let said = self.serving.replace(said, "");
                let said = self.background.replace(&said, "");
                let said = said.trim();
                let said = if said.is_empty() || said == ENDED { "It ended without a reply." } else { said };
                ("finished", said.to_owned())
            }
            "paused" => ("paused", sentence(rest)),
            "failed" => {
                // What happened, not what the lead's told to do about it.
                let mut said = rest;
                for advice in [". Starting it again there fails the same way", ". Read it with read_conversation"] {
                    if let Some(at) = said.find(advice) {
                        said = &said[..at];
                    }
                }
                let said = said.trim();
                ("stopped", sentence(if said.is_empty() { "stopped with an error" } else { said }))
            }
            "not summarized" => {
                let mut said = rest.strip_prefix(':').unwrap_or(rest);
                if let Some(at) = said.find(" Its conversation and work are as they were.") {
                    said = &said[..at];
                }
                let said = said.trim();
                let said = if said.is_empty() || said == "It couldn't." { "It couldn’t summarize its conversation" } else { said };
                ("not summarized", sentence(said))
            }
            "stopped" => ("stopped by you", "You stopped it.".to_owned()),
            "asks" => {
                // COMPAT(2027-03-11): A question, as the box words it (`form_line`): `asks (ask frm_1): <question>`,
                // its choices on the lines after, and how to answer it on the last. A permission:
                // `asks to <what> (ask per_1). Answer with …`; from older boxes, `asks: <question>
                // (ask frm_1). …`.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                let question = rest
                    .strip_prefix("asks (ask ")
                    .and_then(|after| after.split_once("): "))
                    .map(|(_, question)| question.rsplit_once('\n').map_or(question, |(question, _)| question));
                // (A question is shown as it was asked, its choices a line each, without how its
                // lead is to answer it.)
                if let Some(question) = question.map(str::trim).filter(|question| !question.is_empty()) {
                    let lines: Vec<&str> = question.lines().map(without_how).collect();
                    let question = lines.join("\n");
                    return Some(("asks", if lines.len() == 1 { sentence(&question) } else { question }));
                }
                let said = rest.rfind(" (ask ").map_or(rest, |at| &rest[..at]);
                let said = said.strip_prefix("asks: ").unwrap_or(said).trim();
                ("asks", sentence(if said.is_empty() { "asks something" } else { said }))
            }
            // COMPAT(2027-03-11): ("still working", from older boxes, shows nothing; a kind this box doesn't know, too.)
            // Goes when all supported peers, clients and rollback releases use the replacement.
            _ => return None,
        })
    }
}

/// How the lead is told to answer a question's part, as `form_line`'s question words end each
/// part's line with it (kuvo_work's `Part::how`): not the user's to read.
const HOW_TO_ANSWER: [&str; 7] = [
    "yes or no",
    "only the user can answer it, on a page they open",
    "your own words",
    "pick one, or your own words",
    "pick one",
    "pick one or more, or your own words",
    "pick one or more",
];

/// A question's line without the " (pick one)" its lead is told to answer it by.
fn without_how(line: &str) -> &str {
    HOW_TO_ANSWER
        .iter()
        .find_map(|how| line.strip_suffix(&format!(" ({how})")))
        .unwrap_or(line)
}

fn group_id(id: &str) -> bool {
    id.strip_prefix("grp_").is_some_and(|tail| {
        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// Whether `text` is the box's note of a lead's sessions' news: as its mark says, or, from before
/// it was marked, by how it opens.
fn from_its_sessions(text: &str, metadata: &Value) -> bool {
    let note = &metadata["kuvo"]["note"];
    if note.is_object() && note["from"].is_string() && note["line"].is_string() {
        return note["from"] == "Its sessions";
    }
    !text.starts_with("[The user answered] ")
        && ["finished", "still working", "failed", "asks", "stopped"].iter().any(|kind| {
            text.strip_prefix(&format!("[Session {kind}] \""))
                .is_some_and(|title| title.split('\n').next().is_some_and(|line| line.contains('"')))
        })
}

/// Words as a sentence: a capital first, a stop at the end.
fn sentence(words: &str) -> String {
    let words = words.trim();
    let mut chars = words.chars();
    let mut said: String = chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default();
    if !said.ends_with(['.', '!', '?', '…']) {
        said.push('.');
    }
    said
}

/// The stored short summary, or the first sentence of a note from an older schedule.
fn wake_summary(note: &str, given: Option<&str>) -> String {
    let given = given.map(|given| given.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let summary = [given, first_sentence(note)].into_iter().find(|each| !each.is_empty()).unwrap_or_else(|| "Wake-up".into());
    if summary.chars().count() <= SUMMARY_MOST {
        return summary;
    }
    let kept: String = summary.chars().take(SUMMARY_MOST - 1).collect();
    format!("{}…", kept.trim_end())
}

/// The first sentence of `note`'s first line (Markdown's `*` and `` ` `` out of it, and a
/// heading's, quote's or list item's marks at its start), or that line whole when it has no
/// sentence's end: a `.`, `!`, `?` or `…` with a space or the line's end after it.
fn first_sentence(note: &str) -> String {
    let line = note.lines().find(|line| !line.trim().is_empty()).unwrap_or("");
    let plain: String = line.chars().filter(|c| !matches!(c, '*' | '`')).collect();
    let plain = plain.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '>' | '-')).trim();
    let mut chars = plain.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?' | '…') && chars.peek().is_none_or(|(_, next)| next.is_whitespace()) {
            return plain[..at + c.len_utf8()].to_owned();
        }
    }
    plain.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leads_news_is_a_card_a_session_and_a_wake_up_its_summary() {
        let notes = Notes::new().unwrap();
        let mut row = json!({"type": "user", "text": "[Session finished] \"Parser\" in app (address ses_1), after 3 min:\nAll done.\n(Still serving: localhost:3000)\n\n[Session failed] \"\" in app (address ses_2) stopped: out of memory. Read it with read_conversation, then…\n\n[Session still working] \"Old\" (address ses_3)"});
        notes.fill(&mut row);
        assert_eq!(row["metadata"]["kuvo"]["news"], json!([
            {"session": "ses_1", "title": "Parser", "status": "finished", "said": "All done."},
            {"session": "ses_2", "title": "New Session", "status": "stopped", "said": "Stopped: out of memory."},
        ]));
        // A question as the box words it (`form_line`), its choices and all, without how the
        // lead answers it; several at once; one in its own words; a permission; and the older
        // form (#5306).
        let how = "Answer with answer_ask (answer: a choice's label, or your own words), or tell the user in a line and carry on.";
        let text = [
            format!("[Session asks] \"Rust box 7.1\" in app (address ses_4) asks (ask codex-question-call_9): Run the migration on staging now? (pick one)\n- Now\n- Wait for the user\n{how}"),
            format!("[Session asks] \"Deploy\" in app (address ses_6) asks (ask frm_2): 2 questions:\n1. Which region? (pick one)\n   - EU\n   - US\n2. Anything else? (your own words)\nAnswer every part at once with answer_ask, answer as JSON by part number: {{\"1\": \"<label or words>\", \"2\": \"<label or words>\"}}, or tell the user in a line and carry on."),
            format!("[Session asks] \"Notes\" in app (address ses_7) asks (ask frm_3): what should the title say (your own words)\n{how}"),
            "[Session asks] \"Lint\" in app (address ses_5) asks to run a command (ask per_1). Answer with answer_ask if it's yours to allow, or tell the user in a line and carry on.".to_owned(),
            "[Session asks] \"Old\" (address ses_8) asks: Keep the cache? (ask frm_4). Answer with answer_ask.".to_owned(),
        ].join("\n\n");
        let mut asks = json!({"type": "user", "text": text});
        notes.fill(&mut asks);
        assert_eq!(asks["metadata"]["kuvo"]["news"], json!([
            {"session": "ses_4", "title": "Rust box 7.1", "status": "asks", "said": "Run the migration on staging now?\n- Now\n- Wait for the user"},
            {"session": "ses_6", "title": "Deploy", "status": "asks", "said": "2 questions:\n1. Which region?\n   - EU\n   - US\n2. Anything else?"},
            {"session": "ses_7", "title": "Notes", "status": "asks", "said": "What should the title say."},
            {"session": "ses_5", "title": "Lint", "status": "asks", "said": "Asks to run a command."},
            {"session": "ses_8", "title": "Old", "status": "asks", "said": "Keep the cache?"},
        ]));
        let mut wake = json!({"type": "user", "text": "[Wake-up] **Check** the build v1.2 now. Then more.", "metadata": {"kuvo": {"wake": {"summary": "  "}}}});
        notes.fill(&mut wake);
        assert_eq!(wake["metadata"]["kuvo"]["wake"], json!({"summary": "Check the build v1.2 now.", "note": "**Check** the build v1.2 now. Then more."}));
    }
}
