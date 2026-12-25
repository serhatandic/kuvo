//! The words a message shows, as its row (or the steps its turn's line opens) lays them out, from
//! the message as its box gives it to a client: what you wrote and pasted, the agent's words,
//! thinking, what a step printed, changed or was told, and words sent elsewhere. Not what's only
//! told of it: a step's own line, a note to the agent, a turn's end.

use serde_json::Value;

use crate::{
    markdown, output, own_tools,
    said::{Pasted, pasted_in, segments},
    tool_note::{self, first_text_field, kuvo_tool_name, printed},
};

/// The most characters of a pasted line drawn: a minified file's one line, laid out whole, would
/// hold up the conversation (Copy still takes all of it).
pub const PASTED_LINE_MOST: usize = 4_000;

/// `line`, cut to `most` characters, ending in "…" where it was.
pub fn cut(line: &str, most: usize) -> std::borrow::Cow<'_, str> {
    match line.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &line[..at]).into(),
        None => line.into(),
    }
}

/// What `message` shows, in the order it's written, each stretch that reads as one apart. `bot`:
/// in a bot's own chat, which shows what it says to you, not its steps nor what came to it.
pub fn words(message: &Value, bot: bool) -> Vec<String> {
    match message["type"].as_str() {
        Some("user") => user(message, bot),
        Some("assistant") => step(message, bot),
        Some("shell") => match message["output"]["output"].as_str() {
            Some(text) => well(text, message["command"].as_str(), false),
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn written(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn user(message: &Value, bot: bool) -> Vec<String> {
    let kuvo = &message["metadata"]["kuvo"];
    if kuvo["groupTurn"].is_object() || kuvo["proposal"].is_object() {
        return Vec::new();
    }
    let text = message["text"].as_str().unwrap_or_default();
    let parts = &kuvo["parts"];
    let answer = &kuvo["yourAnswer"];
    let answered = answer["title"].is_string() && answer["words"].is_string();
    let words = match parts["words"].as_str() {
        Some(words) => words,
        None if answered => answer["words"].as_str().unwrap_or_default(),
        None => text,
    };
    if !answered {
        let note = &kuvo["note"];
        let noted = kuvo.get("note").is_some();
        let letters = if note["from"] == "Its sessions" && kuvo.get("news").is_none() && !text.trim().is_empty() {
            Some(vec![text.trim()])
        } else if kuvo["groupResult"]["groupChat"].is_object() {
            Some(Vec::new())
        } else if kuvo["wake"]["summary"].is_string() && kuvo["wake"]["note"].is_string() {
            Some(vec![kuvo["wake"]["note"].as_str().unwrap_or_default()])
        } else if let Some(news) = kuvo["news"].as_array().filter(|news| news.iter().any(|each| each["title"].is_string())) {
            Some(news.iter().filter(|each| each["title"].is_string()).filter_map(|each| each["said"].as_str()).collect())
        } else if parts["mail"]["name"].is_string() && parts["mail"]["session"].is_string() || kuvo["person"] == false && !noted {
            Some(vec![words.trim()])
        } else if noted {
            return Vec::new();
        } else {
            None
        };
        if let Some(letters) = letters {
            return letters.into_iter().filter(|said| !bot && !said.trim().is_empty()).flat_map(markdown::blocks).collect();
        }
    }
    let pasted = parts["pasted"].as_array().into_iter().flatten().filter_map(|each| serde_json::from_value::<Pasted>(each.clone()).ok());
    let pasted = pasted_in(words, pasted);
    if only_files(message, words) {
        return Vec::new();
    }
    let mut shown = Vec::new();
    let typed = |text: &str, shown: &mut Vec<String>| shown.extend(segments(text.trim()).into_iter().map(|(_, text)| text).filter(|text| !text.is_empty()));
    let mut after = 0;
    for each in pasted {
        typed(&words[after..each.start], &mut shown);
        let lines = words[each.range()].trim_matches(['\n', '\r']).split('\n').take(output::MOST);
        let text = lines.map(|line| cut(line, PASTED_LINE_MOST)).collect::<Vec<_>>().join("\n");
        shown.extend(Some(text).filter(|text| !text.trim().is_empty()));
        after = each.end;
    }
    typed(&words[after..], &mut shown);
    shown
}

/// Whether it says nothing but its files, whose tiles say them.
fn only_files(message: &Value, words: &str) -> bool {
    let Some(files) = message["attachments"].as_array().filter(|files| !files.is_empty()) else { return false };
    let mut left = words.to_owned();
    let mut names: Vec<_> = files.iter().filter_map(|file| serde_json::from_value::<Pasted>(file["written"].clone()).ok()).map(Pasted::range).collect();
    names.sort_by_key(|range| std::cmp::Reverse(range.start));
    names.dedup();
    for name in names {
        if left.get(name.clone()).is_some_and(|name| name.starts_with('[') && name.ends_with(']')) {
            left.replace_range(name, "");
        }
    }
    left.trim().is_empty()
}

fn step(message: &Value, bot: bool) -> Vec<String> {
    let kuvo = &message["metadata"]["kuvo"];
    if kuvo["groupTurn"].is_object() {
        return Vec::new();
    }
    let marked = |mark: &str, n: usize| kuvo[mark].as_array().is_some_and(|parts| parts.iter().any(|part| part.as_u64() == Some(n as u64)));
    let mut shown = Vec::new();
    for (n, part) in message["content"].as_array().into_iter().flatten().enumerate() {
        match part["type"].as_str() {
            Some("text") if !marked("limitWords", n) && !(bot && marked("folded", n)) => {
                shown.extend(written(&part["text"]).map(markdown::blocks).unwrap_or_default());
            }
            Some("reasoning") if !bot => shown.extend(written(&part["text"]).map(|text| text.trim().to_owned())),
            Some("tool") if !bot => tool(part, &mut shown),
            _ => {}
        }
    }
    let stopped = &kuvo["stopped"];
    if !message["error"].is_null() && let (Some(title), Some(line)) = (stopped["title"].as_str(), stopped["line"].as_str()) {
        shown.push(title.to_owned());
        shown.extend(written(&stopped["line"]).map(|_| line.to_owned()));
    }
    shown
}

fn tool(part: &Value, shown: &mut Vec<String>) {
    let name = match part["name"].as_str().unwrap_or_default() {
        "bash" => "shell",
        name => name,
    };
    let (state, sent) = (&part["state"], &part["sendResult"]);
    let named = |field: &str| part[field]["session"].as_str().is_some_and(|session| !session.is_empty());
    let (started, answered) = (named("startedSession"), named("answeredSession"));
    let input = &state["input"];
    if started || answered || (kuvo_tool_name(name) == "send_message" || sent.is_object()) && sent["outcome"] != "refused" {
        let fields: &[&str] = if started {
            &["task", "prompt", "message", "text"]
        } else if answered {
            &["answer", "reason"]
        } else {
            &["text", "message", "body", "content"]
        };
        shown.extend(first_text_field(input, fields).map(|text| markdown::blocks(&text)).unwrap_or_default());
        if !started && !answered {
            if sent["outcome"] == "failed" {
                shown.extend(sent["words"].as_str().map(str::to_owned));
            } else if !under_way(state) {
                shown.extend(written(&part["sendReply"]["text"]).map(markdown::blocks).unwrap_or_default());
            }
        }
        return;
    }
    if own_tools::is(name, "show_file") && !matches!(state["status"].as_str(), Some("error" | "failed")) {
        return;
    }
    let command = input["command"].as_str().map(str::trim);
    if under_way(state) {
        if name == "shell" && let Some(text) = written(&state["metadata"]["output"]) {
            shown.extend(well(text, command, true));
        }
        return;
    }
    let mut changed = state["metadata"]["files"].as_array().into_iter().flatten().filter_map(|file| file["patch"].as_str()).filter(|patch| patch.lines().any(|line| line.starts_with("@@"))).peekable();
    if changed.peek().is_some() {
        changed.for_each(|patch| shown.extend(diff(patch)));
        return;
    }
    let text = printed(state);
    match name {
        "shell" if state["status"] == "completed" || !text.trim().is_empty() => shown.extend(well(&text, command, true)),
        "grep" | "glob" | "list" | "ls" | "websearch" if !text.trim().is_empty() => shown.extend(well(&text, None, false)),
        _ => if let Some(note) = tool_note::note(name, state) {
            shown.push(note.primary);
            shown.extend(note.secondary);
        },
    }
}

fn under_way(state: &Value) -> bool {
    matches!(state["status"].as_str(), Some("running" | "streaming" | "pending"))
}

/// A command and what it printed, opened whole: its last lines (`tail`), or its first.
fn well(text: &str, command: Option<&str>, tail: bool) -> Vec<String> {
    let mut shown: Vec<String> = command.map(|command| format!("$ {command}")).into_iter().collect();
    let text = text.trim_matches(['\n', '\r']);
    if !text.is_empty() {
        // (Most is short, and in plain letters: as it is.)
        if !text.contains(['\u{1b}', '\r']) && memchr::memchr_iter(b'\n', text.as_bytes()).count() < output::MOST && text.split('\n').all(|line| line.len() <= output::LINE_MOST) {
            shown.push(text.to_owned());
            return shown;
        }
        let before = if tail { text.split('\n').count().saturating_sub(output::MOST) } else { 0 };
        let lines = text.split('\n').skip(before).take(output::MOST);
        shown.push(lines.map(|line| output::capped(&output::plain(line)).into_owned()).collect::<Vec<_>>().join("\n"));
    }
    shown
}

/// The lines of a patch, as a diff shows them.
fn diff(patch: &str) -> Vec<String> {
    let mut shown = Vec::new();
    let (mut in_hunk, mut count) = (false, 0);
    for line in patch.lines() {
        if line.starts_with("@@") {
            // (What a stretch starts after is a line of its own, but for the first.)
            count += usize::from(count > 0);
            in_hunk = true;
            continue;
        }
        if !in_hunk || line.starts_with('\\') {
            continue;
        }
        let Some(text) = line.is_empty().then_some("").or_else(|| line.strip_prefix(['+', '-', ' '])) else {
            in_hunk = false;
            continue;
        };
        if count >= output::MOST {
            break;
        }
        count += 1;
        shown.push(output::capped(text).into_owned());
    }
    shown
}
