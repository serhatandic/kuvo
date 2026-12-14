//! Recover the blocks kept in older messages.

use http::StatusCode;
use kuvo_protocol::routes::post_kuvo_messages_parts as read;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use kuvo_store::message_files::{ATTACHED_HEADINGS, Kept, UNSENT_SUFFIX};
use std::path::Path;

const WIDGET: Block = Block {
    opening: "<from-widget>",
    closing: "</from-widget>",
    headings: &[
        "The user sent this from a widget shown in this conversation (show_widget), titled:",
    ],
};
const ATTACHED: Block = Block {
    opening: "<attached-files>",
    closing: "</attached-files>",
    headings: &ATTACHED_HEADINGS,
};
const REVIEW: Block = Block {
    opening: "<review-comments>",
    closing: "</review-comments>",
    headings: &["Comments on lines of the current changes:"],
};
const NAMED: Block = Block {
    opening: "<named-agents>",
    closing: "</named-agents>",
    headings: &[
        "Agents the user named in this message, by their address. Read one's conversation (read_conversation) only when what the user asks needs what it knows or did, and write to it (send_message) only to ask it something or hand it work; when one is only mentioned, do neither:",
        "Agents the user named with & in this message, by their address. Read one's conversation with read_conversation only when what the user asks needs what it knows or did, and write to it with send_message only to ask it something or hand it work; when the user only mentions one, do neither:",
        "Agents the user named with & in this message. Read one's conversation with read_conversation, or write to it with send_message, by its address:",
    ],
};
const PHONE: Block = Block {
    opening: "<from-phone>",
    closing: "</from-phone>",
    headings: &["The user sent this from Kuvo Code on their iPhone."],
};

struct Block {
    opening: &'static str,
    closing: &'static str,
    headings: &'static [&'static str],
}

impl Block {
    fn escape(&self, text: &mut String) {
        while let Some((start, _)) = self.find(text) {
            text.insert(start + self.opening.len(), ' ');
        }
    }

    fn append(&self, text: &mut String, lines: &[&str]) {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(self.opening);
        for line in lines {
            text.push('\n');
            text.push_str(line);
        }
        text.push('\n');
        text.push_str(self.closing);
    }

    fn take<'a>(&self, text: &'a str) -> Option<(&'a str, Vec<&'a str>)> {
        self.find(text)
            .map(|(start, lines)| (trim(&text[..start]), lines))
    }

    fn find<'a>(&self, text: &'a str) -> Option<(usize, Vec<&'a str>)> {
        let body = text
            .trim_end_matches(is_js_space)
            .strip_suffix(self.closing)?
            .strip_suffix('\n')?;
        let opening = format!("{}\n", self.opening);
        body.rmatch_indices(&opening).find_map(|(offset, _)| {
            let before = &body[..offset];
            if offset > 0 && !before.ends_with('\n') {
                return None;
            }
            let lines: Vec<_> = body[offset + opening.len()..].split('\n').collect();
            self.headings
                .contains(lines.first()?)
                .then_some((offset, lines))
        })
    }
}

#[derive(Serialize, Default)]
pub(crate) struct Parts<'a> {
    pub words: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    widget: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    comments: Vec<Comment<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) paths: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    agents: Vec<Agent<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mail: Option<Agent<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pasted: Vec<Pasted>,
}

/// A part of the words that was pasted (a log, some code), by where it is in them: UTF-8 byte
/// offsets, `start` to `end`. A client shows it apart from what was typed.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pasted {
    start: usize,
    end: usize,
}

/// The most pasted parts one message keeps.
const PASTED_MOST: usize = 100;

/// The pasted parts a client gave (`pasted`, of `words` as it sent them) as they are in `kept`,
/// the words the box keeps: moved past what trimming took off the start, each one inside them, on
/// character bounds, after the one before it; one that isn't is left out. None where the box
/// keeps other words than those sent (a block's tag in them escaped).
fn pasted_parts(given: Option<&Value>, words: &str, kept: &str) -> Vec<Pasted> {
    let trimmed = trim(words);
    if trimmed != kept {
        return Vec::new();
    }
    let lead = words.len() - words.trim_start_matches(is_js_space).len();
    let at = |value: &Value| value.as_u64().and_then(|at| usize::try_from(at).ok()).map(|at| at.saturating_sub(lead).min(kept.len()));
    let mut after = 0;
    let mut pasted = Vec::new();
    for each in given.and_then(Value::as_array).into_iter().flatten() {
        let (Some(start), Some(end)) = (at(&each["start"]), at(&each["end"])) else { continue };
        if start < after || start >= end || !kept.is_char_boundary(start) || !kept.is_char_boundary(end) {
            continue;
        }
        pasted.push(Pasted { start, end });
        after = end;
        if pasted.len() == PASTED_MOST {
            break;
        }
    }
    pasted
}

/// The pasted parts a draft gave of `from` (what was typed), for `to`, the words it's sent with:
/// the same where they're the same; moved past what it replies to where `to` ends with `from`
/// trimmed, as a client writes a quote ahead of it, each kept inside it; none where they're other
/// words (a typed command's).
pub(crate) fn moved_pasted(given: &Value, from: &str, to: &str) -> Option<Value> {
    if to == from {
        return Some(given.clone());
    }
    let trimmed = from.trim();
    let by = to.len().checked_sub(trimmed.len()).filter(|_| to.ends_with(trimmed))?;
    let lead = from.len() - from.trim_start().len();
    let at = |value: &Value| {
        let at = usize::try_from(value.as_u64()?).ok()?;
        by.checked_add(at.saturating_sub(lead).min(trimmed.len()))
    };
    let moved = given
        .as_array()?
        .iter()
        .filter_map(|each| Some(json!({ "start": at(&each["start"])?, "end": at(&each["end"])? })))
        .collect::<Vec<_>>();
    Some(Value::Array(moved))
}

#[derive(Serialize)]
pub(crate) struct Agent<'a> {
    pub name: &'a str,
    pub session: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    New,
    Old,
}

#[derive(Serialize)]
struct Comment<'a> {
    file: &'a str,
    line: i64,
    side: Side,
    snippet: &'a str,
    text: String,
}

fn trim(text: &str) -> &str {
    // JavaScript trim includes BOM and excludes NEL.
    text.trim_matches(is_js_space)
}

fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

fn attachment_path(line: &str) -> bool {
    line.starts_with('/')
        || line.starts_with(r"\\")
        || matches!(line.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

/// A message's metadata as the engine keeps it: its parts, read from its words.
pub fn parts_metadata(text: &str) -> serde_json::Value {
    serde_json::json!({ "kuvo": { "parts": read_parts(text) } })
}

/// The parts a message is read with: those it keeps, else those read from its text (one from
/// before parts were kept names its files in a block at its end).
pub(crate) fn message_parts(text: &str, metadata: Option<&Value>) -> Option<Value> {
    kuvo_store::message_files::kept_parts(metadata).cloned().or_else(|| serde_json::to_value(read_parts(text)).ok())
}

/// The files a message carries, as its box says them (`attachments`, #5557), each one `kept` has
/// with its address (#5597).
pub(crate) async fn message_files(kept: &Kept, text: &str, files: &[Value], metadata: Option<&Value>) -> Value {
    let parts = message_parts(text, metadata);
    serde_json::json!(kuvo_store::message_files::of_message(text, files, parts.as_ref(), kept).await)
}

/// Says the files a row of yours carries on it (`attachments`), each kept by the box at `home` with
/// its address; others are left as they are.
pub(crate) async fn mark_files(home: &Path, row: &mut Value) {
    if !kuvo_store::message_files::carries(row) {
        return;
    }
    let parts = message_parts(row["text"].as_str().unwrap_or_default(), row.get("metadata"));
    kuvo_store::message_files::mark(row, parts.as_ref(), &Kept::of_home(home)).await;
}

pub(crate) fn read_parts(text: &str) -> Parts<'_> {
    if let Some((words, mail)) = mail(text) {
        return Parts {
            words,
            mail: Some(mail),
            ..Parts::default()
        };
    }
    let (text, phone) = match PHONE.take(text) {
        Some((text, _)) => (text, Some(true)),
        None => (text, None),
    };
    let (text, paths) = match ATTACHED.take(text) {
        Some((before, lines)) => {
            let mut heading = "";
            let mut paths = Vec::new();
            for line in lines {
                if ATTACHED.headings.contains(&line) {
                    heading = line;
                } else if attachment_path(line) && heading != ATTACHED.headings[0] {
                    paths.push(line.strip_suffix(UNSENT_SUFFIX).unwrap_or(line));
                }
            }
            (before, paths)
        }
        None => (text, Vec::new()),
    };
    let (text, comments) = match REVIEW.take(text) {
        Some((before, lines)) => (before, review_comments(&lines)),
        None => (text, Vec::new()),
    };
    let (text, agents) = match NAMED.take(text) {
        Some((before, lines)) => {
            let agents = lines
                .iter()
                .skip(1)
                .filter_map(|line| {
                    // (`&` before names were written `@`.)
                    let line = line.strip_prefix("- @").or_else(|| line.strip_prefix("- &"))?;
                    let open = line.find(" (ses_")?;
                    let name = &line[..open];
                    let (session, _) = line[open + 2..].split_once(')')?;
                    (!name.is_empty()).then_some(Agent { name, session })
                })
                .collect();
            (before, agents)
        }
        None => (text, Vec::new()),
    };
    let (words, widget) = match WIDGET.take(text) {
        Some((before, lines)) => (before, Some(trim(&lines[1..].join(" ")).to_owned())),
        None => (text, None),
    };
    Parts {
        words,
        widget,
        comments,
        paths,
        agents,
        phone,
        mail: None,
        pasted: Vec::new(),
    }
}

fn mail(text: &str) -> Option<(&str, Agent<'_>)> {
    const OPENING: &str = "[Message from ";
    let (first, rest) = text.split_at(text.find('\n').unwrap_or(text.len()));
    let (name, address) = first.rsplit_once(" · ")?;
    let name = name.strip_prefix(OPENING)?;
    let (session, _) = address.split_once(']')?;
    if !(session.starts_with("ses_") || session == "unknown") || session.contains(' ') {
        return None;
    }
    let words = rest
        .split_once("\n\n")
        .map_or_else(|| rest.trim_start_matches('\n'), |(_, words)| words);
    Some((words, Agent { name, session }))
}

fn review_comments<'a>(lines: &[&'a str]) -> Vec<Comment<'a>> {
    let mut comments: Vec<Comment<'a>> = Vec::new();
    for (index, &line) in lines.iter().enumerate().skip(1) {
        if lines[index - 1].is_empty()
            && lines
                .get(index + 1)
                .is_some_and(|line| line.starts_with("> "))
            && let Some(header) = comment_header(line)
        {
            comments.push(header);
        } else if let Some(comment) = comments.last_mut() {
            if comment.snippet.is_empty()
                && comment.text.is_empty()
                && let Some(snippet) = line.strip_prefix("> ")
            {
                comment.snippet = snippet;
            } else {
                if !comment.text.is_empty() {
                    comment.text.push('\n');
                }
                comment.text.push_str(line);
            }
        }
    }
    for comment in &mut comments {
        comment.text = comment
            .text
            .trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace())
            .to_owned();
    }
    comments
}

fn comment_header(text: &str) -> Option<Comment<'_>> {
    let header = text.strip_prefix('[')?.strip_suffix(']')?;
    let (header, side) = match header.strip_suffix(" (removed)") {
        Some(header) => (header, Side::Old),
        None => (header, Side::New),
    };
    let (file, line) = header.rsplit_once(':')?;
    let digits = line.strip_prefix(['+', '-']).unwrap_or(line);
    if digits.len() > 18 {
        return None;
    }
    Some(Comment {
        file,
        line: line.parse().ok()?,
        side,
        snippet: "",
        text: String::new(),
    })
}

#[derive(Deserialize)]
struct Texts {
    texts: Vec<String>,
}

pub(crate) fn register(routes: &mut Registry) {
    let invalid = || Refusal::new(StatusCode::BAD_REQUEST, "Send the messages' texts (texts).");
    routes.register::<read::Spec, _, _>(Access::Any, move |call| async move {
        let given: Texts = serde_json::from_slice(&call.request.body).map_err(|_| invalid())?;
        if given.texts.len() > 500 {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Send at most 500 texts at once.",
            ));
        }
        let parts = given
            .texts
            .iter()
            .map(|text| read_parts(text))
            .collect::<Vec<_>>();
        let body: read::Status200 =
            serde_json::from_value(json!({ "parts": parts })).map_err(|_| {
                Refusal::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The message parts could not be read.",
                )
            })?;
        Ok(RouteReply::json::<200>(body))
    });
}

pub(crate) struct Message {
    pub text: String,
    pub parts: Option<Value>,
    pub words: Option<String>,
}

fn add_attachment_lines<'a>(lines: &mut Vec<&'a str>, included: &'a [String], paths: &'a [String]) {
    for (heading, files) in ATTACHED.headings.iter().zip([included, paths]) {
        if !files.is_empty() {
            lines.push(*heading);
            lines.extend(files.iter().map(String::as_str));
        }
    }
}

pub(crate) fn with_attachment_note(
    text: &str,
    attachments: &crate::attachments::Attachments,
    join: bool,
) -> String {
    if attachments.included.is_empty() && attachments.paths.is_empty() {
        return text.to_owned();
    }
    let found = join.then(|| ATTACHED.take(text)).flatten();
    let mut words = found.as_ref().map_or(text, |(before, _)| before).to_owned();
    let mut lines = found.map_or_else(
        || {
            ATTACHED.escape(&mut words);
            Vec::new()
        },
        |(_, lines)| lines,
    );
    add_attachment_lines(&mut lines, &attachments.included, &attachments.paths);
    ATTACHED.append(&mut words, &lines);
    words
}

pub(crate) fn raw_prompt_parts(given: &mut Map<String, Value>, text: &str, phone: bool) {
    let mut parts = read_parts(text);
    if phone {
        parts.phone = Some(true);
    } else if parts.words == text && parts.mail.is_none() {
        return;
    }
    let metadata = given.entry("metadata").or_insert(Value::Null);
    if !metadata.is_object() {
        *metadata = json!({});
    }
    if !metadata["kuvo"].is_object() {
        metadata["kuvo"] = json!({});
    }
    metadata["kuvo"]["parts"] = json!(parts);
}

pub(crate) fn compose(
    given: &Map<String, Value>,
    has_files: bool,
    attachments: &crate::attachments::Attachments,
    phone: bool,
    // COMPAT(2027-03-11): Decode inline parts in the older queue envelope. Goes when no supported peer, client or rollback release uses the earlier protocol.
    legacy_queue: bool,
    naming: &crate::naming::Naming,
    session: &str,
) -> Result<Message, &'static str> {
    if let Some(text) = given.get("text").and_then(Value::as_str) {
        if text.trim().is_empty() && !has_files {
            return Err(if legacy_queue {
                "Send what was written (words)."
            } else {
                "There's nothing to send."
            });
        }
        let kept = given.get("kept") == Some(&Value::Bool(true)) && legacy_queue;
        let again = !legacy_queue || given.get("again") == Some(&Value::Bool(true));
        let text = with_attachment_note(text, attachments, true);
        let mut parts = read_parts(&text);
        if !kept && !again && phone {
            parts.phone = Some(true);
        }
        let parsed = (again || parts.words != text || parts.mail.is_some() || parts.phone.is_some())
            .then(|| json!(parts));
        let provided = given
            .get("metadata")
            .and_then(|metadata| metadata.pointer("/kuvo/parts"))
            .filter(|parts| parts["words"].is_string());
        return Ok(Message {
            parts: if kept {
                provided.cloned().or(parsed)
            } else {
                parsed
            },
            words: given
                .get("words")
                .and_then(Value::as_str)
                .map(str::to_owned),
            text,
        });
    }
    let words = given
        .get("words")
        .and_then(Value::as_str)
        .ok_or("Send what was written (words).")?;
    let mut text = trim(words).to_owned();
    let widget = given.get("widget").and_then(Value::as_str).map(|widget| {
        widget
            .split(['\n', '\r', '\x0b', '\x0c', '\u{85}', '\u{2028}', '\u{2029}'])
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_owned()
    });
    let comments = given
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(given_comment)
        .take(500)
        .collect::<Vec<_>>();
    let lines = |key| {
        given
            .get("notes")
            .and_then(|notes| notes.get(key))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(1000)
            .collect::<Vec<_>>()
    };
    let (included, paths, unsent) = (lines("included"), lines("paths"), lines("unsent"));
    if text.is_empty()
        && widget.is_none()
        && comments.is_empty()
        && !has_files
        && included.is_empty()
        && paths.is_empty()
        && unsent.is_empty()
    {
        return Err("There's nothing to send.");
    }

    let mut shown = None;
    if let Some(widget) = &widget {
        shown = Some(text.clone());
        text = trim(&format!(
            "{words}\n\n{}\n{}\n{widget}\n{}",
            WIDGET.opening, WIDGET.headings[0], WIDGET.closing
        ))
        .to_owned();
    }
    NAMED.escape(&mut text);
    let picked = given
        .get("named")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(200)
        .collect::<Vec<_>>();
    // A widget title is context, never a name the user picked.
    let named = naming.names(words, session, &picked)?;
    if !named.is_empty() {
        shown.get_or_insert_with(|| trim(&text).to_owned());
        append_named(&mut text, naming, &named);
    }
    REVIEW.escape(&mut text);
    if !comments.is_empty() {
        shown.get_or_insert_with(|| trim(&text).to_owned());
        let mut lines = vec![REVIEW.headings[0].to_owned()];
        for comment in &comments {
            let removed = if matches!(comment.side, Side::Old) {
                " (removed)"
            } else {
                ""
            };
            lines.extend([
                String::new(),
                format!("[{}:{}{removed}]", comment.file, comment.line),
                format!("> {}", comment.snippet),
                comment.text.clone(),
            ]);
        }
        REVIEW.append(
            &mut text,
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        );
    }
    ATTACHED.escape(&mut text);
    let mut notes = Vec::new();
    for (heading, contents) in
        ATTACHED
            .headings
            .iter()
            .zip([included.as_slice(), paths.as_slice(), unsent.as_slice()])
    {
        if !contents.is_empty() {
            notes.push(*heading);
            notes.extend(contents);
        }
    }
    add_attachment_lines(&mut notes, &attachments.included, &attachments.paths);
    if !notes.is_empty() {
        shown.get_or_insert_with(|| trim(&text).to_owned());
        ATTACHED.append(&mut text, &notes);
    }
    let kept_words = shown.as_deref().unwrap_or(&text);
    let parts = json!(Parts {
        words: kept_words,
        pasted: pasted_parts(given.get("pasted"), words, kept_words),
        widget,
        comments: comments
            .into_iter()
            .map(|mut comment| {
                comment.text = trim(&comment.text).to_owned();
                comment
            })
            .collect(),
        paths: paths
            .into_iter()
            .chain(unsent)
            .chain(attachments.paths.iter().map(String::as_str))
            .collect(),
        agents: naming.parts(&named),
        phone: phone.then_some(true),
        ..Parts::default()
    });
    Ok(Message {
        text,
        parts: Some(parts),
        words: Some(trim(words).to_owned()),
    })
}

pub(crate) fn append_named(
    text: &mut String,
    naming: &crate::naming::Naming,
    named: &[&crate::naming::Name],
) {
    if named.is_empty() {
        return;
    }
    let lines = named
        .iter()
        .map(|agent| naming.line(agent))
        .collect::<Vec<_>>();
    append_named_lines(text, &lines);
}

pub(crate) fn append_named_lines(text: &mut String, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let block = std::iter::once(NAMED.headings[0])
        .chain(lines.iter().map(String::as_str))
        .collect::<Vec<_>>();
    NAMED.append(text, &block);
}

fn given_comment(value: &Value) -> Option<Comment<'_>> {
    let line = value["line"].as_i64()?;
    if line.unsigned_abs() > (1 << 53) - 1 {
        return None;
    }
    Some(Comment {
        file: value["file"].as_str()?,
        line,
        side: if value["side"] == "old" {
            Side::Old
        } else {
            Side::New
        },
        snippet: value["snippet"].as_str()?,
        text: value["text"].as_str()?.to_owned(),
    })
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn only_at_names_agents_in_new_messages() {
        let directory = serde_json::from_value(json!({"agents":[
            {"session":"ses_a","kind":"bot","name":"Mira"},
            {"session":"ses_b","kind":"bot","name":"Mira"},
            {"session":"ses_c","kind":"session","name":"Other work"}
        ]})).unwrap();
        let given = json!({"words":"&Other work and @Mira", "named":["ses_b"], "widget":"@Other work"});
        let message = compose(
            given.as_object().unwrap(), false, &Default::default(), false, false,
            &directory, "ses_here",
        ).unwrap();
        let agents = read_parts(&message.text).agents;
        assert_eq!(agents.iter().map(|a| a.session).collect::<Vec<_>>(), ["ses_b"]);
    }

    #[test]
    fn old_named_agent_blocks_still_identify_the_session() {
        let saved = "Ask &Mira\n\n<named-agents>\nAgents the user named with & in this message. Read one's conversation with read_conversation, or write to it with send_message, by its address:\n- &Mira (ses_mira): bot, here\n</named-agents>";
        assert_eq!(read_parts(saved).agents[0].session, "ses_mira");
    }

    #[test]
    fn unsent_files_use_computer_and_old_mac_notes_still_parse() {
        let given = json!({"words": "Report", "notes": {"unsent": ["/report"]}});
        let message = compose(
            given.as_object().unwrap(), false, &Default::default(), false, false,
            &Default::default(), "ses_report",
        ).unwrap();
        assert!(message.text.contains("stayed on the user's computer"));
        let old = message.text.replace("user's computer", "user's Mac");
        for text in [&message.text, &old] {
            let parts = read_parts(text);
            assert_eq!(parts.words, "Report");
            assert_eq!(parts.paths, ["/report"]);
        }
    }

    #[test]
    fn new_prompts_skip_phone_instructions_but_saved_messages_still_parse() {
        let mut given = Map::new();
        raw_prompt_parts(&mut given, "Show me the report", true);
        assert_eq!(given["metadata"]["kuvo"]["parts"]["words"], "Show me the report");
        let message = compose(
            json!({"words": "Show me the report"}).as_object().unwrap(),
            false, &Default::default(), true, false, &Default::default(), "ses_report",
        ).unwrap();
        assert_eq!(message.text, "Show me the report");

        let saved = read_parts("Report\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>");
        assert_eq!(saved.words, "Report");
        assert_eq!(saved.phone, Some(true));
    }
}

#[cfg(test)]
mod pasted_tests {
    use super::*;

    #[test]
    fn pasted_parts_move_past_what_trimming_took_and_leave_out_what_doesnt_fit() {
        let words = "  Here's the log:\n\nline 1\nline 2\n";
        let kept = trim(words);
        let given = json!([{ "start": 20, "end": 35 }, { "start": 30, "end": 34 }, { "start": 0, "end": 1 }, { "start": "x", "end": 3 }]);
        // (The second starts inside the first, the third before it ends, the last isn't a number.)
        assert_eq!(pasted_parts(Some(&given), words, kept), [Pasted { start: 18, end: kept.len() }]);
        // Words kept otherwise (a block's tag escaped in them): none.
        assert!(pasted_parts(Some(&given), words, "Other words").is_empty());
        // Not on a character's bounds: left out.
        assert!(pasted_parts(Some(&json!([{ "start": 1, "end": 2 }])), "é and more", "é and more").is_empty());
        assert!(pasted_parts(None, words, kept).is_empty());
    }

    #[test]
    fn a_drafts_pasted_parts_follow_its_words_past_a_quote_and_go_with_other_words() {
        let given = json!([{ "start": 4, "end": 7 }]);
        assert_eq!(moved_pasted(&given, "See log", "See log"), Some(given.clone()));
        assert_eq!(moved_pasted(&given, "See log", "> quoted\n\nSee log"), Some(json!([{ "start": 14, "end": 17 }])));
        assert_eq!(moved_pasted(&given, "/plan See log", "See log"), None);
        // A quote writes what was typed trimmed: what was pasted at its ends stays inside it.
        let edges = json!([{ "start": 6, "end": 13 }]);
        assert_eq!(moved_pasted(&edges, "  See log\n", "> q\n\nSee log"), Some(json!([{ "start": 9, "end": 12 }])));
        assert_eq!(moved_pasted(&json!([{ "start": u64::MAX, "end": u64::MAX }]), "See log", "> q\n\nSee log"), Some(json!([{ "start": 12, "end": 12 }])));
    }
}
