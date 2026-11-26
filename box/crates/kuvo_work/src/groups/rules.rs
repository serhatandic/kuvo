//! Which participant has the floor and what words in a group message count as a mention.
use super::store::{Group, Kind, Message};
use std::collections::{HashMap, HashSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use unicode_segmentation::UnicodeSegmentation;

fn word(ch: char) -> bool {
    ch.is_alphanumeric()
        || is_combining_mark(ch)
        || ch == '_'
        || ch == '\u{200c}'
        || ch == '\u{200d}'
}

fn pass_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().trim_start_matches(|c| !word(c));
    let end = text.find(|c| !word(c)).unwrap_or(text.len());
    let (first, rest) = text.split_at(end);
    first
        .eq_ignore_ascii_case("pass")
        .then_some((first, rest.trim_start_matches(|c| !word(c))))
}

fn no_more(rest: &str) -> bool {
    let rest = rest.to_lowercase();
    rest.is_empty()
        || [
            "nothing",
            "no new",
            "no more",
            "no comment",
            "no further",
            "i've nothing",
            "i have nothing",
            "skip",
            "n/a",
        ]
        .iter()
        .any(|prefix| rest.starts_with(prefix))
}

pub fn is_pass(text: &str) -> bool {
    let text = text.trim();
    text.graphemes(true).count() < 80
        && pass_word(text).is_some_and(|(word, rest)| word == "PASS" || no_more(rest))
}

pub fn is_pass_report(text: &str) -> bool {
    is_pass(text) && pass_word(text).is_some_and(|(_, rest)| no_more(rest))
}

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
    let folded = fold(text);
    let mut found = Vec::new();
    for (id, name) in bots {
        if name.is_empty() {
            continue;
        }
        let needle = fold(&format!("&{name}"));
        if let Some((at, _)) = folded.match_indices(&needle).find(|(at, _)| {
            folded[at + needle.len()..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric())
        }) {
            found.push((at, id));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, id)| id.to_owned()).collect()
}

pub fn next_speaker(
    group: &Group,
    all: &[Message],
    members: &[String],
    quiet: &HashSet<String>,
    names: &HashMap<String, String>,
) -> Option<String> {
    let last = all.iter().rev().find(|message| message.kind != Kind::Note);
    let author = last.and_then(|message| message.author.as_deref());
    let missed_you = |bot: &str| {
        let heard = group
            .heard
            .get(bot)
            .and_then(|id| all.iter().rposition(|message| &message.id == id))
            .map_or(0, |at| at + 1);
        all[heard..]
            .iter()
            .any(|message| message.author.is_none() && message.kind == Kind::Message)
    };
    let candidates: Vec<_> = members
        .iter()
        .filter(|bot| (Some(bot.as_str()) != author || missed_you(bot)) && !quiet.contains(*bot))
        .collect();
    if let Some(last) = last {
        let named = mentions(
            &own_words(&last.text),
            candidates
                .iter()
                .filter_map(|id| names.get(*id).map(|name| (id.as_str(), name.as_str()))),
        );
        if let Some(first) = named.into_iter().next() {
            return Some(first);
        }
    }
    let Some(at) = author.and_then(|author| group.members.iter().position(|bot| bot == author))
    else {
        return candidates.first().map(|bot| (*bot).clone());
    };
    group.members[at + 1..]
        .iter()
        .chain(&group.members[..at])
        .find(|bot| candidates.contains(bot))
        .cloned()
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

pub fn outgrew(size: usize, chat: &str) -> bool {
    size > 30_000 && size > 2 * (chat.len() / 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn existing_discussion_vectors() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../test/agents/groups-rules.json"))
                .unwrap();
        for case in vectors["isPass"].as_array().unwrap() {
            assert_eq!(
                is_pass(case["text"].as_str().unwrap()),
                case["pass"].as_bool().unwrap(),
                "{case}"
            );
        }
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
        for case in vectors["nextSpeaker"].as_array().unwrap() {
            let group = serde_json::from_value(case["group"].clone()).unwrap();
            let messages: Vec<Message> = serde_json::from_value(case["messages"].clone()).unwrap();
            let members: Vec<String> = serde_json::from_value(case["members"].clone()).unwrap();
            let quiet = serde_json::from_value(case["quiet"].clone()).unwrap();
            let names = serde_json::from_value(case["names"].clone()).unwrap();
            assert_eq!(
                json!(next_speaker(&group, &messages, &members, &quiet, &names)),
                case["next"],
                "{case}"
            );
        }
        for case in vectors["parts"].as_array().unwrap() {
            let names: Vec<String> = serde_json::from_value(case["names"].clone()).unwrap();
            let (found, go) = parts(case["text"].as_str().unwrap(), &names);
            assert_eq!(json!(found), case["parts"], "{case}");
            assert_eq!(json!(go), case["go"]);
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
        for case in vectors["splitText"].as_array().unwrap() {
            let names: Vec<String> = serde_json::from_value(case["names"].clone()).unwrap();
            let said: Vec<String> = serde_json::from_value(case["said"].clone()).unwrap();
            assert_eq!(split_text(&names, &said), case["text"].as_str().unwrap());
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
                    &before
                ),
                case["text"].as_str().unwrap()
            );
        }
        for case in vectors["ampersands"].as_array().unwrap() {
            let names: Vec<String> = serde_json::from_value(case["names"].clone()).unwrap();
            assert_eq!(
                ampersands(case["text"].as_str().unwrap(), &names),
                case["shown"].as_str().unwrap(),
                "{case}"
            );
        }
        for case in vectors["seatRules"].as_array().unwrap() {
            let denies =
                serde_json::from_value::<Vec<crate::approval::Rule>>(case["denies"].clone())
                    .unwrap();
            assert_eq!(
                json!(seat_rules(
                    case["folder"].as_str().unwrap(),
                    case["askFirst"].as_bool().unwrap(),
                    &denies
                )),
                case["rules"],
                "{case}"
            );
        }
        for case in vectors["seatInstructions"].as_array().unwrap() {
            let to_bot = |raw: &Value| {
                let mut raw = raw.clone();
                raw["memoryFile"] = json!(format!("{}/MEMORY.md", raw["folder"].as_str().unwrap()));
                serde_json::from_value::<SeatBot>(raw).unwrap()
            };
            let bot = to_bot(&case["bot"]);
            let others: Vec<_> = case["others"]
                .as_array()
                .unwrap()
                .iter()
                .map(to_bot)
                .collect();
            let lead = case["lead"].as_str().and_then(|id| {
                std::iter::once(&bot)
                    .chain(&others)
                    .find(|bot| bot.id == id)
            });
            let group = serde_json::from_value(case["group"].clone()).unwrap();
            assert_eq!(
                seat_instructions(
                    &bot,
                    &group,
                    &others,
                    lead,
                    case["personality"].as_str(),
                    case["identityNote"].as_str().unwrap()
                ),
                case["text"].as_str().unwrap(),
                "{case}"
            );
        }
        for case in vectors["turnText"].as_array().unwrap() {
            let group: Group = serde_json::from_value(case["group"].clone()).unwrap();
            let all: Vec<Message> = serde_json::from_value(case["unheard"].clone()).unwrap();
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
                seat_start_text(
                    bot,
                    &group,
                    &all,
                    case["wrapUp"].as_bool().unwrap(),
                    name,
                    case["named"].as_str()
                ),
                case["start"].as_str().unwrap()
            );
            assert_eq!(
                guest_text(bot, &group, &all, case["asker"].as_str(), name),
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
        for case in vectors["outgrew"].as_array().unwrap() {
            assert_eq!(
                outgrew(
                    case["size"].as_u64().unwrap() as usize,
                    case["chat"].as_str().unwrap()
                ),
                case["outgrew"].as_bool().unwrap()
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
        "\nWrap up this discussion now, the one since the user last wrote: in a few short lines, what was decided, what's still open, and who does what next. Write to the user as \"you\". Don't reply PASS.".into()
    } else {
        format!(
            "\nYour turn, {name}. Reply to the group, or just PASS if you have nothing new to add."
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
    unheard: &[Message],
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

pub fn seat_start_text(
    bot: &str,
    group: &Group,
    all: &[Message],
    wrap_up: bool,
    name: impl Fn(Option<&str>) -> String,
    named: Option<&str>,
) -> String {
    let mut text = chat_text(bot, group, all, &name, CHAT_BUDGET);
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
) -> String {
    let who = asker.map_or_else(|| "the user".into(), |asker| name(Some(asker)));
    format!(
        "You're not in \"{}\", but {who} named you there with &{}, so you answer this once, as a guest.\n\n",
        group.name,
        name(Some(bot))
    ) + &chat_text(bot, group, all, &name, CHAT_BUDGET)
        + &format!(
            "\nYour turn, {}. Reply to the group, or just PASS if you have nothing to add.",
            name(Some(bot))
        )
}

#[derive(Debug, Default)]
pub struct Said {
    pub text: String,
    pub error: Option<String>,
    pub steps: Vec<serde_json::Value>,
    pub size: Option<usize>,
}

/// A seat's final words in each segment of a steered turn, not its asides.
pub fn said(messages: &[serde_json::Value]) -> Said {
    let mut result = Said::default();
    let mut part = String::new();
    let mut found = Vec::new();
    for message in messages {
        match message["type"].as_str() {
            Some("user") => {
                if !part.is_empty() {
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
                    part = words.trim().to_owned();
                }
                result.error = message["error"]["message"].as_str().map(str::to_owned);
            }
            _ => (),
        }
    }
    if !part.is_empty() {
        found.push(part);
    }
    let kept: Vec<_> = found
        .iter()
        .filter(|words| !is_pass(words))
        .map(String::as_str)
        .collect();
    result.text = if kept.is_empty() {
        found.pop().unwrap_or_default()
    } else {
        kept.join("\n\n")
    };
    result
}

/// The latest step in a seat transcript, newest first. Tool output is not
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

/// A bot's identity as its seat is told it.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatBot {
    pub id: String,
    pub name: String,
    pub job: String,
    pub instructions: String,
    pub folder: String,
    pub memory_file: String,
}

pub fn seat_instructions(
    bot: &SeatBot,
    group: &Group,
    others: &[SeatBot],
    lead: Option<&SeatBot>,
    personality: Option<&str>,
    identity_note: &str,
) -> String {
    let who = others
        .iter()
        .map(|bot| {
            if bot.job.is_empty() {
                bot.name.clone()
            } else {
                format!("{} ({})", bot.name, bot.job)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let job = if bot.job.is_empty() {
        String::new()
    } else {
        format!(": {}", bot.job)
    };
    let personality = personality.map_or_else(String::new, |words| format!(" {words}"));
    let instructions = bot.instructions.trim();
    let instructions = if instructions.is_empty() {
        String::new()
    } else {
        format!("\nYour job:\n{instructions}\n")
    };
    let who = if who.is_empty() { "just you" } else { &who };
    let leads = lead.map_or_else(String::new, |lead| {
        if lead.id == bot.id {
            "You lead it.".into()
        } else {
            format!("{} leads it.", lead.name)
        }
    });
    let purpose = group
        .purpose
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or_else(String::new, |purpose| {
            format!(" The chat is for: {purpose}")
        });
    let mut text = format!(
        "You are {}, one of the user's bots in Kuvo Code{job}.{personality}{instructions}\nYour memory file is \"{}\": read it when what's asked is about your work.\n\nThis conversation is your seat in \"{}\", a group chat between the user and these bots: {who}, and you. {leads}{purpose}\n\n",
        bot.name, bot.memory_file, group.name
    );
    text += concat!(
        "Each message you get here holds what was said in the chat since you last spoke, and means it's your turn. Your reply is posted ",
        "to the chat as your message, so write it to the group: a few sentences, plain and to the point, like a colleague in a team ",
        "chat. Add something new: build on what others said instead of repeating it, disagree when you do, and ask someone directly ",
        "with &Name (an ampersand, never @Name). Write to the user as \"you\". If you have nothing new to add, reply with just PASS.\n\n",
        "Answer from what's in the chat and what you know; look things up (read and search files, search the web, read another conversation) only when what's asked needs it, and give small talk and quick questions a straight answer. There are no commands, subagents or messages to other agents here. ",
        "Don't change files or start the work here: the chat is for talking it through. When something needs doing, say who should ",
        "do it. Once the user says go, each of you gets your part in your own conversation, does it there with all your tools, and ",
        "reports back here: don't send anyone the work yourself, and don't wait on it in the chat.\n\n"
    );
    text += identity_note;
    if lead.is_some_and(|lead| lead.id == bot.id) {
        text += concat!(
            "\n\nYou lead this chat. When the user brings something up, you go first: frame it in a line or two and say who should ",
            "weigh in on what. Keep it moving and short. When you're asked to wrap up, sum up what was decided, what's still open ",
            "and who does what."
        );
    }
    text
}

pub fn seat_rules(
    folder: &str,
    ask_first: bool,
    denies: &[crate::approval::Rule],
) -> Vec<crate::approval::Rule> {
    use crate::approval::Rule;
    let mut rules: Vec<_> = [
        "edit",
        "write",
        "patch",
        "question",
        "external_directory",
        "shell",
        "subagent",
        "kuvo-browser_send_message",
        "kuvo-browser_start_session",
        "kuvo-browser_browser_save_pdf",
        "kuvo-browser_browser_upload",
        "kuvo-browser_schedule_wake_up",
        "kuvo-browser_watch_for_change",
        "kuvo-browser_set_job",
        "kuvo-browser_sandbox_ask",
    ]
    .into_iter()
    .map(|action| Rule::new(action, "*", "deny"))
    .collect();
    if ask_first {
        rules.push(Rule::new("webfetch", "*", "deny"));
    }
    rules.push(Rule::new(
        "external_directory",
        &format!("{}/*", folder.trim_end_matches('/')),
        "allow",
    ));
    rules.extend(denies.iter().cloned());
    rules
}

pub fn ampersands(text: &str, names: &[String]) -> String {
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
    let mut marks = HashSet::new();
    for name in names.iter().filter(|name| !name.is_empty()) {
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
                marks.insert(at);
            }
        }
    }
    text.char_indices()
        .map(|(at, ch)| if marks.contains(&at) { '&' } else { ch })
        .collect()
}

#[derive(Debug, serde::Serialize)]
pub struct Part {
    pub name: String,
    pub task: String,
    pub after: Vec<String>,
}

pub fn parts(text: &str, names: &[String]) -> (Vec<Part>, bool) {
    use regex::Regex;
    let mut names: Vec<_> = names.iter().collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.graphemes(true).count()));
    let patterns: Vec<_> = names
        .iter()
        .filter_map(|name| {
            let escaped = regex::escape(name);
            Some((
                *name,
                Regex::new(&format!(
                    r"(?i)^[@&]?{escaped}\s*(?:\(\s*(?:after|once)\s+([^)]*)\))?\s*[:—–-]\s*"
                ))
                .ok()?,
                Regex::new(&format!(
                    r"(?i)(^|[^\p{{L}}\p{{N}}])[@&]?{escaped}($|[^\p{{L}}\p{{N}}])"
                ))
                .ok()?,
            ))
        })
        .collect();
    let bullet = Regex::new(r"^[\s>*•·-]*(\p{Nd}+[.)]\s*)?").expect("constant pattern");
    let mut found: Vec<Part> = Vec::new();
    let mut tasks: HashMap<String, Vec<String>> = HashMap::new();
    let mut go = false;
    for line in text.split([
        '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ]) {
        let line = line.replace("**", "");
        let line = bullet.replace(&line, "");
        let line = line.trim();
        match line.trim_matches(|ch| !word(ch)) {
            "GO" => {
                go = true;
                continue;
            }
            "WAIT" => {
                go = false;
                continue;
            }
            _ => (),
        }
        for (name, pattern, _) in &patterns {
            let Some(captures) = pattern.captures(line) else {
                continue;
            };
            let Some(matched) = captures.get(0) else {
                continue;
            };
            let task = line[matched.end()..].trim();
            if task.is_empty() {
                break;
            }
            let waits_for = captures.get(1).map_or("", |m| m.as_str());
            let after = patterns
                .iter()
                .filter(|(other, _, needle)| other != name && needle.is_match(waits_for))
                .map(|(other, _, _)| (*other).clone());
            match found.iter_mut().find(|part| &part.name == *name) {
                Some(part) => {
                    for other in after {
                        if !part.after.contains(&other) {
                            part.after.push(other);
                        }
                    }
                }
                None => found.push(Part {
                    name: (*name).clone(),
                    task: String::new(),
                    after: after.collect(),
                }),
            }
            tasks
                .entry((*name).clone())
                .or_default()
                .push(task.to_owned());
            break;
        }
    }
    for part in &mut found {
        if let Some(tasks) = tasks.remove(&part.name) {
            part.task = if tasks.len() == 1 {
                tasks.join("")
            } else {
                tasks
                    .iter()
                    .map(|task| format!("- {task}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
        }
    }
    (found, go)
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

pub fn split_text(names: &[String], said: &[String]) -> String {
    let names = names
        .iter()
        .map(|name| format!("&{name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut text = format!(
        "For the app, not the chat: list who does what next, from what was decided, one line for each bot with work, as\n&Name: what they do, with what they need to know\nIf a part can only start once others are done, write it as &Name (after &Other): …; it then starts when theirs is done, with what they reported.\nOnly the bots in this chat ({names}), and only work that was agreed on, not what's still open.\nThen, on a line of its own, GO or WAIT: GO if the user told you to go ahead and do the work (like \"go ahead\", \"do it\", \"get going\", \"do your parts\"), WAIT if they only asked for a plan or haven't decided.\nIf there's no work to hand out, reply just NONE."
    );
    if !said.is_empty() {
        text += "\n\nWhat the user wrote in this discussion:\n";
        text += &said
            .iter()
            .map(|words| format!("\n> {}", words.replace('\n', "\n> ")))
            .collect::<Vec<_>>()
            .join("\n");
    }
    text
}

pub fn compose(
    task: &str,
    group: &Group,
    wrap_up: &str,
    from: &str,
    before: &[(String, String)],
) -> String {
    let mut text = format!(
        "[Work from {} · {}]\n\n{task}\n\n---\nThe user agreed to this in the group chat \"{}\", and this part is yours. What was decided ({from}):\n\n{wrap_up}",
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
    text += "\n\nDo your part here, with all your tools, as you would any task from the user. When it's done, end with a few lines on what you did and anything left over. That last message of yours goes to the chat as your report on its own, so don't send it anywhere; the others' parts start from it.";
    text
}
