//! Which participant has the floor and what words in a group message count as a mention.
use super::store::{Group, Kind, Message};
use std::collections::{HashMap, HashSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, PartialEq, Eq)]
pub struct Segment {
    pub quote: Option<String>,
    pub text: String,
}

pub fn segments(message: &str) -> Vec<Segment> {
    fn close(segments: &mut Vec<Segment>, quote: &mut Option<Vec<&str>>, words: &mut Vec<&str>) {
        let text = words.join("\n").trim().to_owned();
        let quote = quote
            .take()
            .map(|q| q.join("\n").trim().to_owned())
            .filter(|q| !q.is_empty());
        words.clear();
        if quote.is_some() || !text.is_empty() {
            segments.push(Segment { quote, text });
        }
    }
    let mut segments = Vec::new();
    let mut quote: Option<Vec<&str>> = None;
    let mut words = Vec::new();
    let (mut in_code, mut previous_blank, mut quoting) = (false, true, false);
    for line in message.split('\n') {
        let is_quote = !in_code && (line == ">" || line.starts_with("> "));
        if line.starts_with("```") {
            in_code = !in_code;
        }
        if is_quote && (quoting || previous_blank) {
            if !quoting {
                close(&mut segments, &mut quote, &mut words);
            }
            quoting = true;
            quote
                .get_or_insert_with(Vec::new)
                .push(line.strip_prefix("> ").unwrap_or(""));
        } else if !in_code && line == "---" && previous_blank && quote.is_some() && !quoting {
            close(&mut segments, &mut quote, &mut words);
        } else {
            quoting = false;
            words.push(line);
        }
        previous_blank = line
            .trim_matches(|c: char| c == '\t' || c == ' ' || c == '\u{a0}')
            .is_empty();
    }
    close(&mut segments, &mut quote, &mut words);
    if segments.is_empty() {
        segments.push(Segment {
            quote: None,
            text: message.to_owned(),
        });
    }
    segments
}

pub fn own_words(message: &str) -> String {
    segments(message)
        .into_iter()
        .map(|segment| segment.text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn fold(text: &str) -> String {
    text.graphemes(true)
        .map(|g| {
            g.nfd()
                .filter(|c| !is_combining_mark(*c))
                .flat_map(char::to_lowercase)
                .next()
                .map_or_else(|| g.to_owned(), |c| c.to_string())
        })
        .collect()
}

pub fn mentions<'a>(text: &str, bots: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    // Keep positions in the original text, even when a grapheme folds to a different number of bytes.
    let mut folded = String::new();
    let mut positions = HashMap::new();
    for (at, grapheme) in text.grapheme_indices(true) {
        positions.insert(folded.len(), at);
        folded.push_str(&fold(grapheme));
    }
    positions.insert(folded.len(), text.len());
    let mut code = Vec::new();
    let mut fenced = false;
    let mut offset = 0;
    for line in text.split('\n') {
        let fence = line.trim_start_matches([' ', '\t']).starts_with("```");
        if fence || fenced {
            code.push(offset..offset + line.len());
        } else {
            let mut ticks = line.match_indices('`');
            while let (Some((open, _)), Some((close, _))) = (ticks.next(), ticks.next()) {
                code.push(offset + open..offset + close + 1);
            }
        }
        if fence {
            fenced = !fenced;
        }
        offset += line.len() + 1;
    }
    let mut found = Vec::new();
    for (id, name) in bots {
        if name.is_empty() {
            continue;
        }
        let needle = fold(&format!("@{name}"));
        for (at, _) in folded.match_indices(&needle) {
            let Some((&at, &end)) = positions.get(&at).zip(positions.get(&(at + needle.len())))
            else {
                continue;
            };
            let before = text[..at].chars().next_back();
            let mut after = text[end..].chars();
            let following = after.next();
            let starts_word = before
                .is_none_or(|ch| " \t\n\r\u{a0}([{\"'\u{201c}\u{2018}\u{ab}*_~>".contains(ch));
            let ends_word = following.is_none_or(|ch| {
                !ch.is_alphanumeric()
                    && !"_/@".contains(ch)
                    && !(".-:".contains(ch) && after.next().is_some_and(char::is_alphanumeric))
            });
            if starts_word && ends_word && !code.iter().any(|range| range.contains(&at)) {
                found.push((at, id));
                break;
            }
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, id)| id.to_owned()).collect()
}

pub fn limit(members: usize) -> usize {
    members.saturating_mul(3).clamp(4, 16)
}

pub fn guests(all: &[Message], members: &[String], bots: &[(String, String)]) -> Vec<String> {
    let Some(last) = all.iter().rev().find(|message| message.kind != Kind::Note) else {
        return vec![];
    };
    mentions(
        &own_words(&last.text),
        bots.iter()
            .filter(|(id, _)| !members.contains(id) && last.author.as_ref() != Some(id))
            .map(|(id, name)| (id.as_str(), name.as_str())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// A client of any age reads the step itself; `line` says it in the words its own chat says it in.
    #[test]
    fn who_speaks_says_its_last_step_in_words() {
        let step = |status: &str| {
            let input = json!({ "filePath": "/work/pace.rs" });
            json!([{ "type": "assistant", "content": [
                { "type": "text", "text": "Let me look." },
                { "type": "tool", "id": "t", "name": "read", "state": { "status": status, "input": input, "content": ["a long file"] } },
            ] }])
        };
        let said = |status| latest_activity(step(status).as_array().unwrap()).unwrap();
        assert_eq!(said("running")["call"]["line"], "Reading pace.rs");
        let done = said("completed");
        assert_eq!((&done["call"]["line"], &done["call"]["name"], &done["call"]["state"]["content"]), (&json!("Read pace.rs"), &json!("read"), &json!([])));
        // One you didn't let it do was never done, nor was one that failed.
        let ended = |why: &str| {
            let state = json!({ "status": "error", "input": { "filePath": "/work/a.rs" }, "error": { "message": why } });
            let rows = json!([{ "type": "assistant", "content": [{ "type": "tool", "id": "t", "name": "edit", "state": state }] }]);
            latest_activity(rows.as_array().unwrap()).unwrap()["call"]["line"].clone()
        };
        assert_eq!(ended("The user rejected this."), "Editing a.rs · not allowed");
        assert_eq!(ended("No match"), "Editing a.rs · failed");
    }

    #[test]
    fn existing_discussion_vectors() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../test/agents/groups-rules.json"))
                .unwrap();
        let box_vectors: Value =
            serde_json::from_str(include_str!("../../../../test/agents/box-vectors.json")).unwrap();
        for case in box_vectors["segments"].as_array().unwrap() {
            let found: Vec<_> = segments(case["text"].as_str().unwrap())
                .into_iter()
                .map(|part| json!({"quote":part.quote,"text":part.text}))
                .collect();
            assert_eq!(json!(found), case["segments"], "{case}");
        }
        for case in vectors["mentions"].as_array().unwrap() {
            let bots: Vec<_> = case["names"]
                .as_array()
                .unwrap()
                .iter()
                .map(|name| {
                    (
                        format!("bot_{}", name.as_str().unwrap()),
                        name.as_str().unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                json!(mentions(
                    case["text"].as_str().unwrap(),
                    bots.iter().map(|(id, name)| (id.as_str(), *name))
                )),
                case["ids"],
                "{case}"
            );
        }
        for case in vectors["handout"].as_array().unwrap() {
            let members: Vec<String> = serde_json::from_value(case["members"].clone()).unwrap();
            let handout = serde_json::from_value::<Handout>(case["arguments"].clone());
            assert_eq!(
                handout.is_ok_and(|handout| handout.validate(&members)),
                case["valid"].as_bool().unwrap(),
                "{case}"
            );
        }
        for case in vectors["ring"].as_array().unwrap() {
            let tasks: Vec<super::super::store::Task> = case["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|task| {
                    let mut task = task.clone();
                    task["task"] = json!("t");
                    serde_json::from_value(task).unwrap()
                })
                .collect();
            let task = tasks.iter().find(|task| case["task"] == task.id).unwrap();
            assert_eq!(
                json!(
                    ring(task, &tasks)
                        .map(|ring| ring.iter().map(|task| task.id.clone()).collect::<Vec<_>>())
                ),
                case["ring"]
            );
        }
        for case in vectors["compose"].as_array().unwrap() {
            let group = serde_json::from_value(json!({"id":case["chat"]["id"],"name":case["chat"]["name"],"members":[],"seats":{},"heard":{},"created":""})).unwrap();
            let before: Vec<_> = case["before"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| {
                    (
                        part["name"].as_str().unwrap().to_owned(),
                        part["report"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert_eq!(
                compose(
                    case["task"].as_str().unwrap(),
                    &group,
                    case["wrapUp"].as_str().unwrap(),
                    case["from"].as_str().unwrap(),
                    &before,
                    true,
                ),
                case["text"].as_str().unwrap()
            );
        }
        for case in vectors["told"].as_array().unwrap() {
            let chat = serde_json::from_value(case["chat"].clone()).unwrap();
            let text = told(case["bot"].as_str().unwrap(), &chat, case["said"].as_str().unwrap());
            assert!(text.contains("call group_pass"), "{text}");
            assert_eq!(text.contains("call group_hand_out"), case["lead"].as_bool().unwrap(), "{text}");
        }
        for case in vectors["turnText"].as_array().unwrap() {
            let group: Group = serde_json::from_value(case["group"].clone()).unwrap();
            let all: Vec<Message> = serde_json::from_value(case["unheard"].clone()).unwrap();
            let all: Vec<&Message> = all.iter().collect();
            let name = |author: Option<&str>| {
                author.map_or_else(
                    || "User".into(),
                    |id| {
                        case["names"][id]
                            .as_str()
                            .unwrap_or("A bot that left")
                            .to_owned()
                    },
                )
            };
            assert_eq!(
                turn_text(
                    case["bot"].as_str().unwrap(),
                    &group,
                    &all,
                    case["wrapUp"].as_bool().unwrap(),
                    name,
                    case["named"].as_str(),
                    None
                ),
                case["text"].as_str().unwrap()
            );
        }
        for case in vectors["freshText"].as_array().unwrap() {
            let group: Group = serde_json::from_value(case["group"].clone()).unwrap();
            let all: Vec<Message> = serde_json::from_value(case["all"].clone()).unwrap();
            let name = |author: Option<&str>| {
                author.map_or_else(
                    || "User".into(),
                    |id| {
                        case["names"][id]
                            .as_str()
                            .unwrap_or("A bot that left")
                            .to_owned()
                    },
                )
            };
            let bot = case["bot"].as_str().unwrap();
            assert_eq!(
                chat_text(bot, &group, &all, name, CHAT_BUDGET),
                case["chat"].as_str().unwrap()
            );
            assert_eq!(
                start_text(
                    bot,
                    &group,
                    &all,
                    case["wrapUp"].as_bool().unwrap(),
                    name,
                    case["named"].as_str(),
                    CHAT_BUDGET
                ),
                case["start"].as_str().unwrap()
            );
            assert_eq!(
                guest_text(bot, &group, &all, case["asker"].as_str(), name, CHAT_BUDGET),
                case["guest"].as_str().unwrap()
            );
        }
        for case in vectors["chatBudget"].as_array().unwrap() {
            let group: Group = serde_json::from_value(case["group"].clone()).unwrap();
            let all: Vec<Message> = serde_json::from_value(case["all"].clone()).unwrap();
            let name = |author: Option<&str>| {
                if author.is_none() {
                    "User".into()
                } else {
                    "Ada".into()
                }
            };
            assert_eq!(
                chat_text(
                    "bot_ada",
                    &group,
                    &all,
                    name,
                    case["budget"].as_u64().unwrap() as usize
                ),
                case["chat"].as_str().unwrap()
            );
        }
        for case in vectors["said"].as_array().unwrap() {
            let found = said(case["messages"].as_array().unwrap());
            let ids: Vec<_> = found.steps.iter().map(|step| step["id"].clone()).collect();
            assert_eq!(
                json!({"text":found.text,"error":found.error,"steps":ids}),
                json!({"text":case["text"],"error":case["error"],"steps":case["steps"]})
            );
        }
        for case in vectors["guests"].as_array().unwrap() {
            let messages: Vec<Message> = serde_json::from_value(case["messages"].clone()).unwrap();
            let members: Vec<String> = serde_json::from_value(case["members"].clone()).unwrap();
            let bots: Vec<_> = case["bots"]
                .as_array()
                .unwrap()
                .iter()
                .map(|bot| {
                    (
                        bot["id"].as_str().unwrap().to_owned(),
                        bot["name"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert_eq!(
                json!(guests(&messages, &members, &bots)),
                case["guests"],
                "{case}"
            );
        }
    }
}

pub(crate) fn message_label(message: &Message, name: &impl Fn(Option<&str>) -> String) -> String {
    let who = name(message.author.as_deref());
    if message.report.is_some() {
        return format!("{who} (reporting back on its part of the work)");
    }
    match message.kind {
        Kind::WrapUp => format!("{who} (wrap-up)"),
        Kind::Meeting => "Meeting the user scheduled, now".into(),
        _ => who,
    }
}

fn indented(text: &str) -> String {
    text.replace("\r\n", "\n")
        .split([
            '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn turn_end(name: &str, wrap_up: bool) -> String {
    if wrap_up {
        "\nWrap up this discussion now, the one since the user last wrote: in a few short lines, what was decided, what's still open, and who does what next. Write to the user as \"you\". Don't call group_pass for a wrap-up.".into()
    } else {
        format!(
            "\nYour turn, {name}. Reply to the group, or call group_pass if you have nothing new to add."
        )
    }
}

fn latest_within(parts: &[String], budget: usize) -> usize {
    let mut size = 0usize;
    let mut first = parts.len();
    for part in parts.iter().rev() {
        if first != parts.len() && size.saturating_add(part.len()) > budget {
            break;
        }
        size += part.len();
        first -= 1;
    }
    first
}

/// Combine the owner's agent-name blocks from recent user messages, keeping each address once.
pub fn named_blocks(messages: &[Message]) -> Option<String> {
    let blocks = messages
        .iter()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|message| message.author.is_none())
        .filter_map(|message| message.named.as_deref())
        .filter(|block| !block.is_empty())
        .collect::<Vec<_>>();
    if blocks.len() <= 1 {
        return blocks.first().map(|block| (*block).to_owned());
    }
    let mut seen = HashSet::new();
    let mut lines = blocks[0]
        .lines()
        .filter(|line| !line.starts_with("- "))
        .collect::<Vec<_>>();
    let tail = lines.pop()?;
    for line in blocks
        .iter()
        .flat_map(|block| block.lines())
        .filter(|line| line.starts_with("- "))
    {
        if seen.insert(line) {
            lines.push(line);
        }
    }
    lines.push(tail);
    Some(lines.join("\n"))
}

pub fn turn_text(
    bot: &str,
    group: &Group,
    unheard: &[&Message],
    wrap_up: bool,
    name: impl Fn(Option<&str>) -> String,
    named: Option<&str>,
    budget: Option<usize>,
) -> String {
    let mut text = String::new();
    if let Some(taken) = group.retracted.as_ref().and_then(|map| map.get(bot)) {
        text += &format!(
            "The user took back their message starting \"{taken}\" and everything said after it. Set all of that aside: it no longer stands.\n\n"
        );
    }
    if unheard.is_empty() {
        text += &format!("Nothing new in \"{}\" since you last spoke.\n", group.name);
    } else {
        text += &format!("New in \"{}\" since you last spoke:\n", group.name);
        let parts: Vec<_> = unheard[unheard.len().saturating_sub(40)..]
            .iter()
            .map(|message| {
                format!(
                    "\n{}:\n{}\n",
                    message_label(message, &name),
                    indented(&message.text)
                )
            })
            .collect();
        let first = budget.map_or(0, |budget| latest_within(&parts, budget));
        if unheard.len() > 40 || first > 0 {
            text += "\n(Earlier messages left out.)\n";
        }
        text += &parts[first..].concat();
        if let Some(named) = named.filter(|s| !s.is_empty()) {
            text += &format!("\n{named}\n");
        }
    }
    text + &turn_end(&name(Some(bot)), wrap_up)
}

pub const CHAT_BUDGET: usize = 160_000;
/// How much of a group's chat a bot's own conversation is told at once.
pub const TOLD_BUDGET: usize = 32_000;

pub fn chat_text(
    bot: &str,
    group: &Group,
    all: &[Message],
    name: impl Fn(Option<&str>) -> String,
    budget: usize,
) -> String {
    let parts: Vec<_> = all
        .iter()
        .filter(|message| message.kind != Kind::Note)
        .map(|message| {
            let who = if message.author.as_deref() == Some(bot) {
                if message.report.is_some() {
                    "You (reporting back on your part of the work)".into()
                } else if message.kind == Kind::WrapUp {
                    "You (wrap-up)".into()
                } else {
                    "You".into()
                }
            } else {
                message_label(message, &name)
            };
            format!("\n{who}:\n{}\n", indented(&message.text))
        })
        .collect();
    if parts.is_empty() {
        return format!("Nothing has been said in \"{}\" yet.\n", group.name);
    }
    let first = latest_within(&parts, budget);
    let header = if first == 0 {
        format!(
            "Everything said in \"{}\" so far, from the start:\n",
            group.name
        )
    } else {
        let count = if first == 1 {
            "the 1 earlier message is".into()
        } else {
            format!("the {first} earlier messages are")
        };
        format!(
            "What was said in \"{}\" lately ({count} left out, too long to give in full):\n",
            group.name
        )
    };
    header + &parts[first..].concat()
}

pub fn start_text(
    bot: &str,
    group: &Group,
    all: &[Message],
    wrap_up: bool,
    name: impl Fn(Option<&str>) -> String,
    named: Option<&str>,
    budget: usize,
) -> String {
    let mut text = chat_text(bot, group, all, &name, budget);
    if let Some(named) = named.filter(|s| !s.is_empty()) {
        text += &format!("\n{named}\n");
    }
    text + &turn_end(&name(Some(bot)), wrap_up)
}

pub fn guest_text(
    bot: &str,
    group: &Group,
    all: &[Message],
    asker: Option<&str>,
    name: impl Fn(Option<&str>) -> String,
    budget: usize,
) -> String {
    let who = asker.map_or_else(|| "the user".into(), |asker| name(Some(asker)));
    format!(
        "You're not in \"{}\", but {who} named you there with @{}, so you answer this once, as a guest.\n\n",
        group.name,
        name(Some(bot))
    ) + &chat_text(bot, group, all, &name, budget)
        + &format!(
            "\nYour turn, {}. Reply to the group, or call group_pass if you have nothing to add.",
            name(Some(bot))
        )
}

#[derive(Debug, Default)]
pub struct Said {
    pub text: String,
    pub error: Option<String>,
    pub steps: Vec<serde_json::Value>,
    pub passed: bool,
    pub handout: Option<Handout>,
    /// The rows of its conversation its words are from (none for words that came from elsewhere).
    pub rows: Vec<String>,
}

/// A bot's final words in each part of its turn (a message it read partway starts a part), not
/// its asides.
pub fn said(messages: &[serde_json::Value]) -> Said {
    let mut result = Said::default();
    let mut part = (String::new(), None::<String>);
    let mut found = Vec::new();
    for message in messages {
        match message["type"].as_str() {
            Some("user") => {
                if !part.0.is_empty() {
                    found.push(std::mem::take(&mut part));
                }
            }
            Some("assistant") => {
                let content = message["content"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                result.steps.extend(
                    content
                        .iter()
                        .filter(|block| block["type"] == "tool")
                        .cloned(),
                );
                let words = content
                    .iter()
                    .filter(|block| block["type"] == "text")
                    .map(|block| block["text"].as_str().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !words.trim().is_empty() {
                    part = (
                        words.trim().to_owned(),
                        message["id"].as_str().map(str::to_owned),
                    );
                }
                result.error = message["error"]["message"].as_str().map(str::to_owned);
            }
            _ => (),
        }
    }
    if !part.0.is_empty() {
        found.push(part);
    }
    result.text = found
        .iter()
        .map(|(words, _)| words.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    result.rows = found.iter().filter_map(|(_, row)| row.clone()).collect();
    result
}

/// The latest step of a bot's turn, its rows newest first. Tool output is not
/// part of the live activity line; the full step is kept with the final words.
pub fn latest_activity(recent: &[serde_json::Value]) -> Option<serde_json::Value> {
    use serde_json::{Value, json};
    for row in recent {
        if row["type"] == "user" {
            break;
        }
        if row["type"] != "assistant" {
            continue;
        }
        let content = row["content"].as_array()?;
        for block in content.iter().rev() {
            match block["type"].as_str() {
                Some("tool") => {
                    let mut call = block.clone();
                    if call["state"]["status"] == "completed" {
                        call["state"]["content"] = json!([]);
                    } else if call["state"]["status"] == "error"
                        && let Some(state) = call["state"].as_object_mut()
                    {
                        state.remove("content");
                    }
                    // (In the words a conversation's own line says it.)
                    let words = kuvo_engine::step_words(call["name"].as_str().unwrap_or_default(), &call["state"]);
                    call["line"] = words.into();
                    return Some(json!({"kind":"tool","call":call}));
                }
                Some("reasoning") => {
                    let text = block["text"].as_str().unwrap_or_default();
                    let line = text
                        .lines()
                        .rev()
                        .map(|line| line.replace("**", "").trim().to_owned())
                        .find(|line| !line.is_empty());
                    if let Some(line) = line {
                        let text = if line.graphemes(true).count() > 100 {
                            format!("{}…", line.graphemes(true).take(99).collect::<String>())
                        } else {
                            line
                        };
                        return Some(json!({"kind":"thinking","text":text}));
                    }
                }
                Some("text")
                    if block["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty()) =>
                {
                    return Some(json!({"kind":"writing"}));
                }
                _ => (),
            }
        }
    }
    None::<Value>
}

/// What a bot's own conversation is told for its turn in a group: where it is and how its answer
/// goes back, then what was said (`said`, ending with its turn).
pub fn told(me: &str, chat: &super::peer::Context, said: &str) -> String {
    let others = chat
        .members
        .iter()
        .filter(|member| member.id != me)
        .map(|member| {
            if member.job.is_empty() {
                member.name.clone()
            } else {
                format!("{} ({})", member.name, member.job)
            }
        })
        .collect::<Vec<_>>();
    let with = if others.is_empty() {
        "the user".to_owned()
    } else {
        format!("the user, {}", others.join(", "))
    };
    let lead = match &chat.lead {
        Some(lead) => chat.members.iter().find(|member| &member.id == lead),
        None => chat.members.first(),
    };
    let leads = match lead {
        Some(lead) if lead.id == me => " You lead it.".to_owned(),
        Some(lead) => format!(" {} leads it.", lead.name),
        None => String::new(),
    };
    let purpose = chat
        .purpose
        .as_deref()
        .filter(|purpose| !purpose.is_empty())
        .map_or_else(String::new, |purpose| format!(" It's for: {purpose}"));
    let mut text = format!(
        "[Group chat \"{}\", with {with} and you.{leads}{purpose}]\n\n",
        chat.name
    );
    text += concat!(
        "Your answer to this message is posted to the group as your message, so write it to the group: a few sentences, ",
        "plain and to the point, like a colleague in a team chat. Add something new: build on what others said instead of ",
        "repeating it, and disagree when you do. If you'd only agree or repeat, call group_pass. Each of you speaks ",
        "once a round, and a round ends when everyone has. Ask another bot with @Name only what it alone can ",
        "answer: it replies once, and then the chat waits for the user. When what's left is the user's call (a go-ahead, a ",
        "yes or no, a time), say in a line what you need from the user and stop; don't hand it to another bot. Write to the ",
        "user as \"you\". Talk it through first: don't change files or start the work until the user says go. Then each of ",
        "you gets its part as a message of its own, does it with all its tools, and reports back.\n\n"
    );
    if lead.is_some_and(|lead| lead.id == me) {
        text += concat!(
            "You lead this chat. When the user brings something up, you go first: frame it in a line or two; the others each ",
            "add after you. Keep it short. When you're asked to wrap up, sum up what was decided, what's still open and who ",
            "does what. At the end of your turn, call group_hand_out with agreed work for the bots in this chat. ",
            "Set go to true only if the user told you to start; use empty parts if there is no work.\n\n"
        );
    }
    text + said
}

/// What the card in a bot's conversation shows of what was said in its group: the latest messages,
/// each with who said it.
pub fn card(messages: &[&Message], name: impl Fn(Option<&str>) -> String) -> String {
    let shown: Vec<_> = messages
        .iter()
        .copied()
        .filter(|message| message.kind != Kind::Note)
        .rev()
        .take(10)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|message| format!("{}: {}", message_label(message, &name), message.text.trim()))
        .collect();
    tail(&shown.join("\n\n"), CARD_MOST)
}

/// How much a card in a bot's conversation shows.
pub const CARD_MOST: usize = 4000;

/// The end of `text`, `most` bytes at most, marked where it was cut.
pub fn tail(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_owned();
    }
    let mut start = text.len() - most;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// The lead's explicit hand-out, not a reading of its answer in the chat.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Handout {
    pub parts: Vec<Part>,
    pub go: bool,
}
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub name: String,
    pub task: String,
    #[serde(default)]
    pub after: Vec<String>,
}

impl Handout {
    pub fn validate(&self, members: &[String]) -> bool {
        let names: HashSet<_> = self.parts.iter().map(|part| &part.name).collect();
        self.parts.len() == names.len()
            && self.parts.iter().all(|part| {
                members.iter().filter(|name| *name == &part.name).count() == 1
                    && !part.task.trim().is_empty()
                    && part.after.iter().all(|other| other != &part.name && names.contains(other))
            })
    }
}

pub fn ring<'a>(
    task: &'a super::store::Task,
    all: &'a [super::store::Task],
) -> Option<Vec<&'a super::store::Task>> {
    use super::store::{Task, TaskState};
    // A dependency cycle may never start; track visited work IDs, not bot names.
    fn path<'a>(
        part: &'a Task,
        start: &'a Task,
        all: &'a [Task],
        seen: &mut HashSet<&'a str>,
    ) -> Option<Vec<&'a Task>> {
        let after = part.after.as_deref().unwrap_or_default();
        for next in all.iter().filter(|next| {
            next.state == TaskState::Waiting && next.id != part.id && after.contains(&next.bot)
        }) {
            if next.id == start.id {
                return Some(vec![part]);
            }
            if seen.insert(&next.id)
                && let Some(mut rest) = path(next, start, all, seen)
            {
                rest.insert(0, part);
                return Some(rest);
            }
        }
        None
    }
    path(task, task, all, &mut HashSet::new())
}

pub fn compose(
    task: &str,
    group: &Group,
    wrap_up: &str,
    from: &str,
    before: &[(String, String)],
    user_started: bool,
) -> String {
    let source = if user_started { "The user agreed to this" } else { "An approved work source assigned this" };
    let mut text = format!(
        "[Work from {} · {}]\n\n{task}\n\n---\n{source} in the group chat \"{}\", and this part is yours. What was decided ({from}):\n\n{wrap_up}",
        group.name, group.id, group.name
    );
    if !before.is_empty() {
        text += "\n\nThe parts before yours are done. What they reported:\n";
        text += &before
            .iter()
            .map(|(name, report)| format!("\n**{name}**: {report}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    if user_started {
        text += "\n\nDo your part here, with all your tools, as you would any task from the user.";
    } else {
        text += "\n\nApproved work source. Accept only work within your job. Ask the user before anything destructive, paid, involving secrets or reaching outside.";
    }
    text += " When it's done, end with a few lines on what you did and anything left over. That last message of yours goes to the chat as your report on its own, so don't send it anywhere; the others' parts start from it.";
    text
}
