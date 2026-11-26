//! A bot's own conversation remembers its group chats. Keep the transcript in
//! its bot folder and give the conversation only a short recap and addresses.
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

pub(super) fn recap(kept: &Kept, names: &HashMap<String, String>, clock: &Clock<'_>) -> String {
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

/// Only changed transcripts are rewritten, and the bot is told the newest
/// four chats. On last use all of its local group instruction is taken away.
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
    #[derive(serde::Deserialize)]
    struct Recap {
        name: String,
        #[serde(rename = "with")]
        others: Vec<String>,
        file: String,
        recap: String,
        time: String,
    }
    let mut all: Vec<Recap> = selected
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
            Recap {
                name: chat.record.group.name.clone(),
                others,
                file,
                recap: recap(chat, names, clock),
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
                    .filter_map(|entry| serde_json::from_value::<Recap>(entry.clone()).ok()),
            );
        }
    }
    if all.is_empty() {
        return Ok(None);
    }
    all.sort_by(|a, b| b.time.cmp(&a.time));
    let mut text = format!(
        "You also take part in group chats in Kuvo Code, with the user and other bots. You remember them as you would a meeting: a recap of each is below, newest first, and the whole of each is in a file in \"{}\". When the user mentions one of these chats, or something talked about there, go by this, and read the file when you need more. What's marked \"{}\" is what you said.",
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
            "\n\n## \"{}\"{with}, in {}\n{}",
            chat.name, chat.file, chat.recap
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
        assert!(text.contains("## \"Team\" with Ben"));
        assert!(
            text.contains("User · Oct 22, 2026 at 8:00 AM: Plan?"),
            "{text}"
        );
        assert!(
            std::fs::read_to_string(folder.join("groups/grp_a.md"))
                .unwrap()
                .contains("Plan?")
        );
        forget(home.path(), "bot_a", "grp_a").unwrap();
        assert!(!folder.join("groups/grp_a.md").exists());
    }
}
