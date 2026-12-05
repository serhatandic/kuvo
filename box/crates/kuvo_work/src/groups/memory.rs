//! A bot's own conversation remembers its group chats. What was said to it there, and what it
//! answered, is in that conversation already (#5242): keep each whole chat in its bot folder and
//! give the conversation only the list of its chats and their files.
use super::{
    rules,
    store::{Kept, Kind, Message, Status},
};
use crate::bots::here::BotHere;
use icu_datetime::{
    DateTimeFormatter,
    fieldsets::YMDT,
    input::{Date, DateTime, Time},
};
use icu_locale_core::Locale;
use jiff::{Timestamp, tz::TimeZone};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};
use unicode_segmentation::UnicodeSegmentation;

/// Use the user's clock and language; load the locale formatter once for a
/// recap refresh, not once for each message. The default English spelling
/// is the reference's established form.
pub(super) struct Clock<'a> {
    zone: &'a TimeZone,
    words: DateWords,
}
enum DateWords {
    English,
    Localized(Box<DateTimeFormatter<YMDT>>),
    Invalid,
}
impl<'a> Clock<'a> {
    pub(super) fn new(zone: &'a TimeZone, locale: Option<&str>) -> Self {
        let words = match locale {
            None => DateWords::English,
            Some(locale) if locale.eq_ignore_ascii_case("en-US") => DateWords::English,
            Some(locale) => Locale::try_from_str(locale)
                .ok()
                .and_then(|locale| {
                    DateTimeFormatter::try_new(
                        locale.into(),
                        icu_datetime::fieldsets::YMD::medium().with_time_hm(),
                    )
                    .ok()
                })
                .map(|formatter| DateWords::Localized(Box::new(formatter)))
                .unwrap_or(DateWords::Invalid),
        };
        Self { zone, words }
    }
    fn when(&self, time: &str) -> String {
        let Ok(stamp) = time.parse::<Timestamp>() else {
            return time.into();
        };
        let local = stamp.to_zoned(self.zone.clone());
        match &self.words {
            DateWords::English => local.strftime("%b %-d, %Y at %-I:%M %p").to_string(),
            DateWords::Localized(formatter) => {
                let formatted = Date::try_new_iso(
                    i32::from(local.year()),
                    local.month() as u8,
                    local.day() as u8,
                )
                .ok()
                .zip(Time::try_new(local.hour() as u8, local.minute() as u8, 0, 0).ok())
                .map(|(date, time)| formatter.format(&DateTime { date, time }).to_string());
                formatted.unwrap_or_else(|| time.into())
            }
            DateWords::Invalid => time.into(),
        }
    }
}

fn name(names: &HashMap<String, String>, author: Option<&str>) -> String {
    author.map_or_else(
        || "User".into(),
        |id| {
            names
                .get(id)
                .cloned()
                .unwrap_or_else(|| "A bot that left".into())
        },
    )
}

/// The recap a bot on another computer is sent with a chat: only for a computer from before bots
/// answered groups in their own conversations (#5242), whose bot answers from a seat and so
/// hasn't them; one whose bots have `own_turns` has what was said in its conversation. Goes with
/// the releases that made seats.
pub(super) fn recap_for(
    own_turns: bool,
    kept: &Kept,
    names: &HashMap<String, String>,
    clock: &Clock<'_>,
) -> Option<String> {
    (!own_turns).then(|| recap(kept, names, clock))
}

/// The last three discussions of a chat.
fn recap(kept: &Kept, names: &HashMap<String, String>, clock: &Clock<'_>) -> String {
    let mut discussions: Vec<Vec<&Message>> = Vec::new();
    for message in kept
        .messages
        .iter()
        .filter(|message| message.kind != Kind::Note)
    {
        let new = discussions.last().is_none_or(|current| {
            message.author.is_none() && current.last().is_some_and(|last| last.author.is_some())
        });
        if new {
            discussions.push(vec![message]);
        } else if let Some(current) = discussions.last_mut() {
            current.push(message);
        }
    }
    discussions
        .iter()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .flat_map(|discussion| {
            let asked = discussion
                .iter()
                .take_while(|message| message.author.is_none())
                .count();
            let rest = &discussion[asked..];
            let wrap_up = rest
                .iter()
                .rev()
                .find(|message| message.kind == Kind::WrapUp);
            let shown = wrap_up.map_or_else(
                || rest[rest.len().saturating_sub(4)..].to_vec(),
                |message| vec![*message],
            );
            discussion[..asked]
                .iter()
                .copied()
                .chain(shown)
                .map(|message| {
                    let length = message.text.graphemes(true).count();
                    let words = if length > 500 {
                        format!(
                            "{}…",
                            message.text.graphemes(true).take(500).collect::<String>()
                        )
                    } else {
                        message.text.clone()
                    };
                    format!(
                        "{} · {}: {words}",
                        rules::message_label(message, &|author| name(names, author)),
                        clock.when(&message.time)
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn transcript(
    kept: &Kept,
    names: &HashMap<String, String>,
    clock: &Clock<'_>,
) -> String {
    let participants = kept
        .record
        .group
        .members
        .iter()
        .filter_map(|id| names.get(id))
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let mut text = format!(
        "# {}\n\nA group chat in Kuvo Code between the user and {participants}.\n",
        kept.record.group.name
    );
    for message in &kept.messages {
        if message.kind == Kind::Note {
            text += &format!("\n_{}_\n", message.text);
        } else {
            text += &format!(
                "\n**{}** · {}\n\n{}\n",
                rules::message_label(message, &|author| name(names, author)),
                clock.when(&message.time),
                message.text
            );
        }
    }
    text
}

/// Only changed transcripts are rewritten, and the bot is told its newest four chats: who's in
/// each, when it was last active and its file, never what was said, which its conversation has. On
/// last use all of its local group instruction is taken away.
pub(super) fn remember(
    bot: &BotHere,
    chats: &[&Kept],
    names: &HashMap<String, String>,
    clock: &Clock<'_>,
) -> io::Result<Option<String>> {
    let folder = bot.folder.join("groups");
    let mut selected: Vec<_> = chats
        .iter()
        .copied()
        .filter(|chat| {
            chat.record.status == Status::Active
                && chat.record.group.members.contains(&bot.id)
                && !chat.messages.is_empty()
        })
        .collect();
    selected.sort_by(|a, b| {
        b.messages
            .last()
            .map(|m| m.time.as_str())
            .unwrap_or(&b.record.group.created)
            .cmp(
                a.messages
                    .last()
                    .map(|m| m.time.as_str())
                    .unwrap_or(&a.record.group.created),
            )
    });
    for chat in &selected {
        let file = folder.join(format!("{}.md", chat.record.group.id));
        let contents = transcript(chat, names, clock);
        if kuvo_store::files::text_of(&file).as_deref() != Some(contents.as_str()) {
            kuvo_store::files::write_secret(&file, contents.as_bytes())?;
        }
    }
    // (A peer's entry also keeps the recap an older owner sends: not shown, as for these.)
    #[derive(serde::Deserialize)]
    struct Chat {
        name: String,
        #[serde(rename = "with")]
        others: Vec<String>,
        file: String,
        time: String,
    }
    let mut all: Vec<Chat> = selected
        .into_iter()
        .map(|chat| {
            let others = chat
                .record
                .group
                .members
                .iter()
                .filter(|id| *id != &bot.id)
                .filter_map(|id| names.get(id))
                .cloned()
                .collect();
            let file = folder
                .join(format!("{}.md", chat.record.group.id))
                .to_string_lossy()
                .into_owned();
            Chat {
                name: chat.record.group.name.clone(),
                others,
                file,
                time: chat
                    .messages
                    .last()
                    .map(|m| m.time.clone())
                    .unwrap_or_else(|| chat.record.group.created.clone()),
            }
        })
        .collect();
    // The earlier box kept recaps of groups hosted elsewhere in one file.
    // Keep them when a local group advances or is deleted.
    let peer_memory = bot
        .folder
        .parent()
        .and_then(Path::parent)
        .map(|home| home.join("groups/peer-memory.json"));
    if let Some(kept) = peer_memory
        .and_then(|file| kuvo_store::files::text_of(&file))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    {
        if let Some(entries) = kept[&bot.id].as_object() {
            all.extend(
                entries
                    .values()
                    .filter(|entry| entry["forgotten"] != true)
                    .filter_map(|entry| serde_json::from_value::<Chat>(entry.clone()).ok()),
            );
        }
    }
    if all.is_empty() {
        return Ok(None);
    }
    all.sort_by(|a, b| b.time.cmp(&a.time));
    let mut text = format!(
        "You also take part in group chats in Kuvo Code, with the user and other bots. What was said to you there, and what you answered, is in this conversation; the whole of each chat is in a file in \"{}\". Your chats are below, newest first. When the user mentions one of them, or something talked about there, read its file if this conversation doesn't have it. In a file, what's marked \"{}\" is what you said.\n",
        folder.display(),
        bot.name()
    );
    for chat in all.into_iter().take(4) {
        let with = if chat.others.is_empty() {
            String::new()
        } else {
            format!(" with {}", chat.others.join(", "))
        };
        text += &format!(
            "\n- \"{}\"{with}, last active {}: {}",
            chat.name,
            clock.when(&chat.time),
            chat.file
        );
    }
    Ok(Some(text))
}

pub fn forget(home: &Path, bot: &str, group: &str) -> io::Result<()> {
    if !crate::bots::here::bot_id(bot) || !super::store::group_id(group) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file: PathBuf = home
        .join("bots")
        .join(bot)
        .join("groups")
        .join(format!("{group}.md"));
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn writes_the_chat_in_the_bot_folder_and_recaps_it() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("bot.json"),
            serde_json::to_vec(&json!({"kuvo":1,"id":"bot_a","name":"Ada"})).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("session"), "ses_a").unwrap();
        let bot = BotHere::read(&home.path().join("bots"), "bot_a").unwrap();
        let group=serde_json::from_value(json!({"id":"grp_a","name":"Team","members":["bot_a","bot_b"],"seats":{},"heard":{},"created":"2026-10-22T08:00:00Z"})).unwrap();
        let messages = serde_json::from_value(
            json!([{"id":"gm_a","text":"Plan?","time":"2026-10-22T08:00:00Z","kind":"message"}]),
        )
        .unwrap();
        let kept = Kept {
            record: super::super::store::Record::new(group),
            messages,
        };
        let names = HashMap::from([
            ("bot_a".into(), "Ada".into()),
            ("bot_b".into(), "Ben".into()),
        ]);
        let text = remember(&bot, &[&kept], &names, &Clock::new(&TimeZone::UTC, None))
            .unwrap()
            .unwrap();
        let file = folder.join("groups/grp_a.md");
        assert!(
            text.ends_with(&format!(
                "\n- \"Team\" with Ben, last active Oct 22, 2026 at 8:00 AM: {}",
                file.display()
            )),
            "{text}"
        );
        assert!(!text.contains("Plan?"), "{text}");
        assert!(
            std::fs::read_to_string(folder.join("groups/grp_a.md"))
                .unwrap()
                .contains("Plan?")
        );
        forget(home.path(), "bot_a", "grp_a").unwrap();
        assert!(!folder.join("groups/grp_a.md").exists());
    }

    /// The conversation has what was said to the bot: its instructions only list its chats,
    /// newest first and at most four, each with its file, however long the chats are.
    #[test]
    fn the_instructions_list_the_newest_chats_and_their_files_not_what_was_said() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("bot.json"),
            serde_json::to_vec(&json!({"kuvo":1,"id":"bot_a","name":"Ada"})).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("session"), "ses_a").unwrap();
        let bot = BotHere::read(&home.path().join("bots"), "bot_a").unwrap();
        let names = HashMap::from([
            ("bot_a".into(), "Ada".into()),
            ("bot_b".into(), "Ben".into()),
        ]);
        let long = "word ".repeat(400);
        let chats: Vec<Kept> = (1..=5)
            .map(|day| {
                let group = serde_json::from_value(json!({
                    "id": format!("grp_{day}"), "name": format!("Chat {day}"),
                    "members": ["bot_a", "bot_b"], "seats": {}, "heard": {},
                    "created": "2026-10-01T08:00:00Z",
                }))
                .unwrap();
                let messages = serde_json::from_value(json!((0..20).map(|n| json!({
                    "id": format!("gm_{day}_{n}"), "text": format!("{long}xyzzy {day}.{n}"),
                    "time": format!("2026-10-{:02}T08:{n:02}:00Z", day),
                    "kind": "message", "author": if n % 2 == 1 { json!("bot_b") } else { json!(null) },
                })).collect::<Vec<_>>()))
                .unwrap();
                Kept { record: super::super::store::Record::new(group), messages }
            })
            .collect();
        let text = remember(
            &bot,
            &chats.iter().collect::<Vec<_>>(),
            &names,
            &Clock::new(&TimeZone::UTC, None),
        )
        .unwrap()
        .unwrap();
        assert!(!text.contains("xyzzy"), "{text}");
        assert!(text.len() < 2_000, "{} bytes: {text}", text.len());
        let listed: Vec<_> = text.lines().filter(|line| line.starts_with("- ")).collect();
        let expected: Vec<_> = [5, 4, 3, 2]
            .iter()
            .map(|day| {
                format!(
                    "- \"Chat {day}\" with Ben, last active Oct {day}, 2026 at 8:19 AM: {}",
                    folder.join(format!("groups/grp_{day}.md")).display()
                )
            })
            .collect();
        assert_eq!(listed, expected);
        // Every chat is still kept whole in its file.
        for day in 1..=5 {
            let kept = std::fs::read_to_string(folder.join(format!("groups/grp_{day}.md"))).unwrap();
            assert!(kept.contains(&format!("xyzzy {day}.19")));
        }
    }

    /// A computer whose bots answer in their own conversations isn't sent a recap of what its
    /// bot's conversation has; an older one, whose bot answers from a seat, still is.
    #[test]
    fn only_a_computer_with_seats_is_sent_a_recap() {
        let group = serde_json::from_value(json!({"id":"grp_a","name":"Team","members":["bot_a"],"seats":{},"heard":{},"created":"2026-10-22T08:00:00Z"})).unwrap();
        let messages = serde_json::from_value(json!([
            {"id":"gm_a","text":"Plan?","time":"2026-10-22T08:00:00Z","kind":"message"},
            {"id":"gm_b","text":"Ship it.","time":"2026-10-22T08:01:00Z","kind":"message","author":"bot_a"},
        ]))
        .unwrap();
        let kept = Kept { record: super::super::store::Record::new(group), messages };
        let names = HashMap::from([("bot_a".into(), "Ada".into())]);
        let zone = TimeZone::UTC;
        let clock = Clock::new(&zone, None);
        assert_eq!(recap_for(true, &kept, &names, &clock), None);
        assert_eq!(
            recap_for(false, &kept, &names, &clock).as_deref(),
            Some("User · Oct 22, 2026 at 8:00 AM: Plan?\nAda · Oct 22, 2026 at 8:01 AM: Ship it.")
        );
    }
}
